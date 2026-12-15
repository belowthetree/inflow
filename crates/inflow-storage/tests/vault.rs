//! Password vault: AEAD round trips, AAD binding, tamper resistance, key-file
//! handling and `secrets` table CRUD (T3.1).
//!
//! The platform is faked so the tests run everywhere: a reversible XOR store
//! stands in for DPAPI and a recording ACL answers `Hardened`. One Windows-only
//! test exercises the real DPAPI + SDDL stack end to end.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use inflow_domain::ids::ItemId;
use inflow_domain::{ErrorCode, IwError, Result};
use inflow_storage::db::Db;
use inflow_storage::platform::{AclOutcome, DirAcl, SecretStore, SecretStoreKind};
use inflow_storage::vault::{
    delete_secret_for_item, items_with_secret, secret_for_item, upsert_secret, SealedSecret, Vault,
    MAX_SECRET_PLAINTEXT_BYTES, VAULT_KEY_FILE, VAULT_KEY_ID, VAULT_NONCE_BYTES,
};
use inflow_testkit::TempDataDir;
use rusqlite::params;

const ITEM_A: &str = "11111111-1111-4111-8111-111111111111";
const ITEM_B: &str = "22222222-2222-4222-8222-222222222222";
const ITEM_C: &str = "33333333-3333-4333-8333-333333333333";

const FAKE_PREFIX: &[u8] = b"fake-protected:";
const FAKE_XOR: u8 = 0x5a;

/// A reversible stand-in for DPAPI: fixed prefix + XOR, checked on unprotect.
struct FakeSecretStore;

impl SecretStore for FakeSecretStore {
    fn kind(&self) -> SecretStoreKind {
        SecretStoreKind::DpapiCurrentUser
    }

    fn protect(&self, plaintext: &[u8]) -> Result<Vec<u8>> {
        let mut protected = FAKE_PREFIX.to_vec();
        protected.extend(plaintext.iter().map(|byte| byte ^ FAKE_XOR));
        Ok(protected)
    }

    fn unprotect(&self, ciphertext: &[u8]) -> Result<Vec<u8>> {
        let body = ciphertext.strip_prefix(FAKE_PREFIX).ok_or_else(|| {
            IwError::new(
                ErrorCode::SecretStoreError,
                "the fake store payload is invalid",
            )
        })?;
        Ok(body.iter().map(|byte| byte ^ FAKE_XOR).collect())
    }
}

/// An ACL that records every `restrict_file` call and claims success.
#[derive(Clone, Default)]
struct RecordingDirAcl {
    restricted: Arc<Mutex<Vec<PathBuf>>>,
}

impl RecordingDirAcl {
    fn new() -> Self {
        Self::default()
    }

    fn calls(&self) -> Vec<PathBuf> {
        self.restricted.lock().expect("ACL call log").clone()
    }
}

impl DirAcl for RecordingDirAcl {
    fn harden_dir(&self, _dir: &Path) -> Result<AclOutcome> {
        Ok(AclOutcome::Hardened)
    }

    fn restrict_file(&self, file: &Path) -> Result<AclOutcome> {
        self.restricted
            .lock()
            .expect("ACL call log")
            .push(file.to_path_buf());
        Ok(AclOutcome::Hardened)
    }

    fn current_sddl(&self, _path: &Path) -> Result<Option<String>> {
        Ok(None)
    }
}

fn fake_vault(temp: &TempDataDir) -> (Vault, RecordingDirAcl) {
    let acl = RecordingDirAcl::new();
    let vault = Vault::with_platform(
        temp.path(),
        Box::new(FakeSecretStore),
        Box::new(acl.clone()),
    );
    (vault, acl)
}

fn open_db() -> (TempDataDir, Db) {
    let dir = TempDataDir::new();
    let db = Db::open(dir.path().join("infoworld.db")).expect("open database");
    (dir, db)
}

fn insert_items(db: &Db, ids: &[&str]) {
    db.write(|transaction| {
        for id in ids {
            transaction
                .execute(
                    "INSERT INTO items (id, title, primary_type, security_level, cloud_policy,
                                        current_revision, created_at, updated_at)
                     VALUES (?1, 'password description', 'note', 'private', 'local_only', 1, 1, 1)",
                    params![id],
                )
                .map_err(|error| IwError::storage(error.to_string()))?;
        }
        Ok(())
    })
    .expect("seed items");
}

fn sealed_from(stored: &inflow_storage::vault::StoredSecret) -> SealedSecret {
    SealedSecret {
        key_id: stored.key_id.clone(),
        nonce: stored.nonce.clone(),
        ciphertext: stored.ciphertext.clone(),
    }
}

fn assert_decrypt_failed(vault: &Vault, item_id: &str, sealed: &SealedSecret) {
    let error = vault
        .open(item_id, sealed)
        .expect_err("must reject the secret");
    assert_eq!(error.code(), ErrorCode::SecretStoreError);
    assert_eq!(error.details()["reason"], "decrypt_failed");
}

fn assert_key_unavailable(error: &IwError) {
    assert_eq!(error.code(), ErrorCode::SecretStoreError);
    assert_eq!(error.details()["reason"], "key_unavailable");
}

#[test]
fn seal_and_open_round_trip_with_fresh_nonces() {
    let temp = TempDataDir::new();
    let (vault, _acl) = fake_vault(&temp);
    let plaintext = b"hunter2-\xe4\xb8\xad\xe6\x96\x87";

    let first = vault.seal(ITEM_A, plaintext).expect("first seal");
    let second = vault.seal(ITEM_A, plaintext).expect("second seal");

    assert_eq!(vault.open(ITEM_A, &first).expect("open first"), plaintext);
    assert_eq!(vault.open(ITEM_A, &second).expect("open second"), plaintext);
    assert_eq!(first.key_id, VAULT_KEY_ID);
    assert_eq!(first.nonce.len(), VAULT_NONCE_BYTES);
    assert!(first.ciphertext.len() >= 16);
    assert_ne!(first.nonce, second.nonce, "every seal needs a fresh nonce");
    assert_ne!(
        first.ciphertext, second.ciphertext,
        "a fresh nonce must change the ciphertext"
    );
    assert!(
        !first
            .ciphertext
            .windows(plaintext.len())
            .any(|window| window == plaintext),
        "the ciphertext must not embed the plaintext"
    );
    assert!(
        !format!("{first:?}").contains("hunter2"),
        "Debug output must not carry the plaintext"
    );
}

#[test]
fn a_sealed_secret_is_bound_to_its_item_id() {
    let temp = TempDataDir::new();
    let (vault, _acl) = fake_vault(&temp);
    let sealed = vault
        .seal(ITEM_A, b"aad-bound-plaintext")
        .expect("seal for item A");

    assert_decrypt_failed(&vault, ITEM_B, &sealed);
    let error = vault.open(ITEM_B, &sealed).expect_err("AAD mismatch");
    assert!(!error.message().contains("aad-bound-plaintext"));
    assert!(!format!("{error:?}").contains("aad-bound-plaintext"));
}

#[test]
fn tampered_secrets_fail_closed_without_partial_plaintext() {
    let temp = TempDataDir::new();
    let (vault, _acl) = fake_vault(&temp);
    let sealed = vault
        .seal(ITEM_A, b"tamper-target-plaintext")
        .expect("seal");

    let mut flipped = sealed.clone();
    flipped.ciphertext[0] ^= 0x01;
    assert_decrypt_failed(&vault, ITEM_A, &flipped);

    let mut bad_nonce = sealed.clone();
    bad_nonce.nonce.pop();
    assert_decrypt_failed(&vault, ITEM_A, &bad_nonce);

    let mut bad_key_id = sealed.clone();
    bad_key_id.key_id = "vault-aes256gcm-v2".to_owned();
    assert_decrypt_failed(&vault, ITEM_A, &bad_key_id);

    let mut truncated = sealed.clone();
    truncated.ciphertext.truncate(15);
    assert_decrypt_failed(&vault, ITEM_A, &truncated);

    let error = vault.open(ITEM_A, &flipped).expect_err("tampered");
    let rendered = format!("{error:?}");
    assert!(!rendered.contains("tamper-target-plaintext"));
    assert!(!rendered.contains(&temp.path().display().to_string()));
}

#[test]
fn the_master_key_is_created_protected_and_reused() {
    let temp = TempDataDir::new();
    let (vault, acl) = fake_vault(&temp);
    assert!(!vault.key_path().exists());
    assert!(vault.key_path().ends_with(VAULT_KEY_FILE));

    let first = vault.seal(ITEM_A, b"first-password").expect("first seal");
    assert!(vault.key_path().is_file(), "the first seal creates the key");

    let calls = acl.calls();
    assert!(
        calls.iter().any(|path| path == vault.key_path()),
        "the key file must be restricted: {calls:?}"
    );
    assert!(
        calls.iter().any(|path| path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().ends_with(".tmp"))),
        "the temporary key file must be restricted before the rename: {calls:?}"
    );

    let key_bytes = std::fs::read(vault.key_path()).expect("read the key file");
    let text = String::from_utf8(key_bytes.clone()).expect("utf-8 key file");
    assert!(text.contains("\"version\":1"), "key file: {text}");
    assert!(
        text.contains(&format!("\"key_id\":\"{VAULT_KEY_ID}\"")),
        "key file: {text}"
    );
    assert!(
        !text.contains("\"protected\":\"\""),
        "the key must be protected: {text}"
    );

    let second = vault.seal(ITEM_B, b"second-password").expect("second seal");
    let after = std::fs::read(vault.key_path()).expect("read the key file again");
    assert_eq!(
        key_bytes, after,
        "the second seal must reuse the existing master key"
    );
    assert_eq!(
        vault.open(ITEM_A, &first).expect("first opens"),
        b"first-password"
    );
    assert_eq!(
        vault.open(ITEM_B, &second).expect("second opens"),
        b"second-password"
    );
}

#[test]
fn missing_or_corrupt_key_files_report_key_unavailable() {
    let temp = TempDataDir::new();
    let (vault, _acl) = fake_vault(&temp);
    let sealed = vault.seal(ITEM_A, b"recover-me").expect("seal");

    std::fs::remove_file(vault.key_path()).expect("remove the key file");
    let error = vault.open(ITEM_A, &sealed).expect_err("missing key");
    assert_key_unavailable(&error);
    assert!(!error.message().contains(&temp.path().display().to_string()));

    std::fs::write(vault.key_path(), b"{not-json").expect("corrupt the key file");
    let error = vault.open(ITEM_A, &sealed).expect_err("corrupt key");
    assert_key_unavailable(&error);
    // A corrupt key file is never silently replaced: that would destroy every
    // secret sealed by the original key without warning.
    let error = vault.seal(ITEM_A, b"new").expect_err("corrupt key");
    assert_key_unavailable(&error);

    for payload in [
        "{}",
        "{\"version\":2,\"key_id\":\"vault-aes256gcm-v1\",\"protected\":\"AA==\"}",
        "{\"version\":1,\"key_id\":\"other\",\"protected\":\"AA==\"}",
        "{\"version\":1,\"key_id\":\"vault-aes256gcm-v1\",\"protected\":\"***\"}",
    ] {
        std::fs::write(vault.key_path(), payload).expect("write an invalid key file");
        let error = vault.open(ITEM_A, &sealed).expect_err("invalid key file");
        assert_key_unavailable(&error);
    }
}

#[test]
fn invalid_inputs_are_rejected_before_the_key_is_touched() {
    let temp = TempDataDir::new();
    let (vault, _acl) = fake_vault(&temp);

    let error = vault.seal(ITEM_A, b"").expect_err("empty plaintext");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "secret");

    let too_long = vec![b'x'; MAX_SECRET_PLAINTEXT_BYTES + 1];
    let error = vault
        .seal(ITEM_A, &too_long)
        .expect_err("over-long plaintext");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "secret");
    assert!(!error.message().contains(&"x".repeat(32)));

    for bad in [
        String::new(),
        "short".to_owned(),
        "a".repeat(35),
        "a".repeat(37),
    ] {
        let error = vault.seal(&bad, b"value").expect_err("invalid item id");
        assert_eq!(error.code(), ErrorCode::ValidationError);
        assert_eq!(error.details()["field"], "item_id");
    }
    assert!(
        !vault.key_path().exists(),
        "a rejected seal must not create the key file"
    );

    // Exactly at the limit is accepted.
    let at_limit = vec![b'x'; MAX_SECRET_PLAINTEXT_BYTES];
    let sealed = vault.seal(ITEM_A, &at_limit).expect("at the limit");
    assert_eq!(vault.open(ITEM_A, &sealed).expect("open"), at_limit);
}

#[test]
fn secrets_upsert_in_place_and_cascade_with_the_item() {
    let (temp, db) = open_db();
    let (vault, _acl) = fake_vault(&temp);
    insert_items(&db, &[ITEM_A, ITEM_B, ITEM_C]);

    let first = vault.seal(ITEM_A, b"first-password").expect("seal first");
    let secret_id = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    db.write(|transaction| upsert_secret(transaction, secret_id, ITEM_A, &first))
        .expect("insert the secret");

    let stored = db
        .read(|connection| secret_for_item(connection, ITEM_A))
        .expect("read the secret")
        .expect("the secret exists");
    assert_eq!(stored.id, secret_id);
    assert_eq!(stored.item_id, ITEM_A);
    assert_eq!(stored.key_id, VAULT_KEY_ID);
    assert_eq!(stored.nonce.len(), VAULT_NONCE_BYTES);
    assert_eq!(
        vault.open(ITEM_A, &sealed_from(&stored)).expect("open"),
        b"first-password"
    );
    assert!(db
        .read(|connection| secret_for_item(connection, ITEM_B))
        .expect("read a missing secret")
        .is_none());

    // A second upsert replaces the material but keeps id and created_at.
    std::thread::sleep(Duration::from_millis(20));
    let second = vault.seal(ITEM_A, b"second-password").expect("seal second");
    let replacement_id = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
    db.write(|transaction| upsert_secret(transaction, replacement_id, ITEM_A, &second))
        .expect("update the secret");
    let updated = db
        .read(|connection| secret_for_item(connection, ITEM_A))
        .expect("read the updated secret")
        .expect("the secret exists");
    assert_eq!(updated.id, secret_id, "the primary key is not replaced");
    assert_eq!(updated.created_at, stored.created_at);
    assert!(updated.updated_at >= stored.updated_at);
    assert_ne!(updated.ciphertext, stored.ciphertext);
    assert_eq!(
        vault.open(ITEM_A, &sealed_from(&updated)).expect("open"),
        b"second-password"
    );

    // Ownership lookup is a set membership question.
    let item_a = ItemId::parse(ITEM_A, "item_id").expect("item A");
    let item_b = ItemId::parse(ITEM_B, "item_id").expect("item B");
    let owned = db
        .read(|connection| items_with_secret(connection, &[item_a, item_b]))
        .expect("ownership");
    assert_eq!(owned, BTreeSet::from([item_a]));

    // Delete is idempotent and reports whether a row went away.
    assert!(db
        .write(|transaction| delete_secret_for_item(transaction, ITEM_A))
        .expect("delete"));
    assert!(!db
        .write(|transaction| delete_secret_for_item(transaction, ITEM_A))
        .expect("delete again"));

    // Hard-deleting the item cascades to its secret row.
    let sealed = vault.seal(ITEM_C, b"cascade-password").expect("seal");
    db.write(|transaction| {
        upsert_secret(
            transaction,
            "cccccccc-cccc-4ccc-8ccc-cccccccccccc",
            ITEM_C,
            &sealed,
        )
    })
    .expect("insert the cascading secret");
    db.write(|transaction| {
        transaction
            .execute("DELETE FROM items WHERE id = ?1", params![ITEM_C])
            .map_err(|error| IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("hard delete the item");
    assert!(db
        .read(|connection| secret_for_item(connection, ITEM_C))
        .expect("read after cascade")
        .is_none());
}

#[test]
fn items_with_secret_batches_more_than_sixty_four_ids() {
    let (temp, db) = open_db();
    let (vault, _acl) = fake_vault(&temp);
    let ids: Vec<ItemId> = (0..70).map(|_| ItemId::new_v7()).collect();
    let id_strings: Vec<String> = ids.iter().map(ToString::to_string).collect();
    db.write(|transaction| {
        for id in &id_strings {
            transaction
                .execute(
                    "INSERT INTO items (id, title, primary_type, security_level, cloud_policy,
                                        current_revision, created_at, updated_at)
                     VALUES (?1, 'description', 'note', 'private', 'local_only', 1, 1, 1)",
                    params![id],
                )
                .map_err(|error| IwError::storage(error.to_string()))?;
        }
        Ok(())
    })
    .expect("seed 70 items");

    for (index, item_id) in id_strings.iter().enumerate() {
        if index % 10 != 0 {
            continue;
        }
        let sealed = vault.seal(item_id, b"batched-password").expect("seal");
        let secret_id = ItemId::new_v7().to_string();
        db.write(|transaction| upsert_secret(transaction, &secret_id, item_id, &sealed))
            .expect("upsert");
    }

    let found = db
        .read(|connection| items_with_secret(connection, &ids))
        .expect("one batched lookup");
    assert_eq!(found.len(), 7);
    for (index, id) in ids.iter().enumerate() {
        assert_eq!(found.contains(id), index % 10 == 0, "index {index}");
    }
    assert!(db
        .read(|connection| items_with_secret(connection, &ids[1..3]))
        .expect("short lookup")
        .is_empty());
    assert!(db
        .read(|connection| items_with_secret(connection, &[]))
        .expect("empty lookup")
        .is_empty());
}

#[test]
fn vault_is_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Vault>();
}

#[cfg(any(windows, target_os = "macos"))]
#[test]
fn the_real_platform_store_round_trips_a_secret() {
    let temp = TempDataDir::new();
    let vault = Vault::new(temp.path());
    let plaintext = b"real-platform-vault-secret-\xe4\xb8\xad\xe6\x96\x87";

    let sealed = vault
        .seal(ITEM_A, plaintext)
        .expect("seal with platform store");
    assert!(vault.key_path().is_file());
    assert!(!format!("{sealed:?}").contains("real-platform"));
    assert_eq!(vault.open(ITEM_A, &sealed).expect("open"), plaintext);
    // A second open works from disk state alone.
    assert_eq!(vault.open(ITEM_A, &sealed).expect("open again"), plaintext);

    #[cfg(unix)]
    {
        let mode = inflow_storage::platform::default_dir_acl()
            .current_sddl(vault.key_path())
            .expect("query vault key mode");
        assert_eq!(mode.as_deref(), Some("0600"));
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
#[test]
fn the_null_platform_store_fails_closed() {
    let temp = TempDataDir::new();
    let vault = Vault::new(temp.path());
    let error = vault
        .seal(ITEM_A, b"must-not-be-stored")
        .expect_err("the null store must refuse to protect the key");
    assert_eq!(error.code(), ErrorCode::SecretNotSupported);
    assert!(
        !vault.key_path().exists(),
        "no plaintext key fallback may be created"
    );
}
