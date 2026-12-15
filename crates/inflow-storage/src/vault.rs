//! Password vault: AES-256-GCM sealed secrets bound to one item.
//!
//! A password is stored as two independent pieces. The *description* is an
//! ordinary item (documents, chunks, FTS and vectors), while the password
//! itself is only ever written as the `ciphertext` of one `secrets` row.
//! `item_id` is both the unique index from the description to the sealed secret
//! and the AEAD associated data, so moving a row to another item makes it
//! undecryptable.
//!
//! The 32-byte master key lives in `<data dir>/vault.key` as
//! `{"version":1,"key_id":"vault-aes256gcm-v1","protected":"<base64>"}`, where
//! `protected` is the platform [`SecretStore`] payload (DPAPI `CurrentUser` on
//! Windows). The file is written with the same temp file + `fsync` +
//! `restrict_file` + `rename` sequence as `secrets.json`; a platform without a
//! real store fails closed, so a vault is never created there.
//!
//! Nothing in this module puts a plaintext, a ciphertext or a local path into
//! an error message, a `details` entry or a `Debug` output.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use chrono::Utc;
use inflow_domain::ids::ItemId;
use inflow_domain::{ErrorCode, IwError, Result};
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use ring::rand::{SecureRandom, SystemRandom};
use rusqlite::{params, params_from_iter, Connection, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::platform::{default_dir_acl, default_secret_store, AclOutcome, DirAcl, SecretStore};

/// Name of the master-key file inside the data directory.
pub const VAULT_KEY_FILE: &str = "vault.key";

/// Stable key identifier written with every sealed secret (rotation hook).
pub const VAULT_KEY_ID: &str = "vault-aes256gcm-v1";

/// Master-key length in bytes (AES-256).
pub const VAULT_KEY_BYTES: usize = 32;

/// AES-GCM nonce length in bytes.
pub const VAULT_NONCE_BYTES: usize = 12;

/// Largest accepted secret plaintext, in bytes.
pub const MAX_SECRET_PLAINTEXT_BYTES: usize = 16 * 1024;

/// Length of the GCM authentication tag appended to every ciphertext.
const GCM_TAG_BYTES: usize = 16;

/// Length of every bare item or secret id (a hyphenated UUID).
const ID_BYTES: usize = 36;

/// Key-file format version accepted by [`Vault`].
const KEY_FILE_VERSION: u32 = 1;

/// Number of item ids per `IN (...)` lookup in [`items_with_secret`].
const ITEM_LOOKUP_BATCH: usize = 64;

/// One sealed secret: what the `secrets` row stores.
///
/// `Debug` prints lengths only: a ciphertext must never reach a log line.
#[derive(Clone, PartialEq, Eq)]
pub struct SealedSecret {
    /// Which master key sealed it (see [`VAULT_KEY_ID`]).
    pub key_id: String,
    /// The 12-byte GCM nonce.
    pub nonce: Vec<u8>,
    /// AES-256-GCM ciphertext including the authentication tag.
    pub ciphertext: Vec<u8>,
}

impl std::fmt::Debug for SealedSecret {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SealedSecret")
            .field("key_id", &self.key_id)
            .field("nonce_bytes", &self.nonce.len())
            .field("ciphertext_bytes", &self.ciphertext.len())
            .finish()
    }
}

/// One stored `secrets` row (ciphertext only; never plaintext).
///
/// `Debug` prints lengths only, like [`SealedSecret`].
#[derive(Clone, PartialEq, Eq)]
pub struct StoredSecret {
    /// Primary key of the row.
    pub id: String,
    /// The item whose description indexes this secret.
    pub item_id: String,
    /// Which master key sealed it.
    pub key_id: String,
    /// The 12-byte GCM nonce.
    pub nonce: Vec<u8>,
    /// AES-256-GCM ciphertext including the authentication tag.
    pub ciphertext: Vec<u8>,
    /// Row creation time (UTC microseconds).
    pub created_at: i64,
    /// Last write time (UTC microseconds).
    pub updated_at: i64,
}

impl std::fmt::Debug for StoredSecret {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StoredSecret")
            .field("id", &self.id)
            .field("item_id", &self.item_id)
            .field("key_id", &self.key_id)
            .field("nonce_bytes", &self.nonce.len())
            .field("ciphertext_bytes", &self.ciphertext.len())
            .field("created_at", &self.created_at)
            .field("updated_at", &self.updated_at)
            .finish()
    }
}

/// The password vault: the master key file plus its platform protection.
pub struct Vault {
    path: PathBuf,
    store: Box<dyn SecretStore>,
    acl: Box<dyn DirAcl>,
    lock: Mutex<()>,
}

impl Vault {
    /// Wrap `root`, using the platform secret store and ACL implementation.
    ///
    /// The master key lives at `root/vault.key`. Nothing is read or written
    /// here: the key is created by the first [`Vault::seal`] call.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self::with_platform(root, default_secret_store(), default_dir_acl())
    }

    /// Wrap `root` with explicit platform implementations (tests, embedding).
    pub fn with_platform(
        root: impl Into<PathBuf>,
        store: Box<dyn SecretStore>,
        acl: Box<dyn DirAcl>,
    ) -> Self {
        Self {
            path: root.into().join(VAULT_KEY_FILE),
            store,
            acl,
            lock: Mutex::new(()),
        }
    }

    /// Where the master-key file lives (never its contents).
    pub fn key_path(&self) -> &Path {
        &self.path
    }

    /// Encrypt `plaintext` for `item_id` (AAD), creating the master key on
    /// first use.
    ///
    /// # Errors
    ///
    /// `validation_error` for a malformed `item_id` or an empty/over-long
    /// plaintext, `secret_not_supported` when the platform has no usable secret
    /// store, or `secret_store_error` when the key file cannot be read, written
    /// or protected.
    pub fn seal(&self, item_id: &str, plaintext: &[u8]) -> Result<SealedSecret> {
        validate_item_id(item_id)?;
        if plaintext.is_empty() {
            return Err(IwError::validation("secret", "secret must not be empty"));
        }
        if plaintext.len() > MAX_SECRET_PLAINTEXT_BYTES {
            return Err(IwError::validation(
                "secret",
                format!("secret must be at most {MAX_SECRET_PLAINTEXT_BYTES} bytes"),
            ));
        }

        let _guard = self.lock();
        let mut key_bytes = match self.load_master_key()? {
            Some(key) => key,
            None => self.create_master_key()?,
        };
        let key = aead_key(&mut key_bytes)?;

        let mut nonce = [0u8; VAULT_NONCE_BYTES];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| store_error("cannot generate a vault nonce"))?;

        let mut ciphertext = plaintext.to_vec();
        key.seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(item_id.as_bytes()),
            &mut ciphertext,
        )
        .map_err(|_| store_error("cannot encrypt the secret"))?;

        Ok(SealedSecret {
            key_id: VAULT_KEY_ID.to_owned(),
            nonce: nonce.to_vec(),
            ciphertext,
        })
    }

    /// Decrypt a sealed secret; the AAD must be the same `item_id`.
    ///
    /// Returns `secret_store_error` with `details["reason"] = "decrypt_failed"`
    /// for an unsupported key id, a malformed nonce/ciphertext or an
    /// authentication failure, and `"key_unavailable"` when the master key file
    /// is missing or cannot be unprotected. A failed open never returns a
    /// partial plaintext.
    pub fn open(&self, item_id: &str, sealed: &SealedSecret) -> Result<Vec<u8>> {
        if sealed.key_id != VAULT_KEY_ID {
            return Err(decrypt_error());
        }
        if sealed.nonce.len() != VAULT_NONCE_BYTES {
            return Err(decrypt_error());
        }
        if sealed.ciphertext.len() < GCM_TAG_BYTES {
            return Err(decrypt_error());
        }
        let mut nonce = [0u8; VAULT_NONCE_BYTES];
        nonce.copy_from_slice(&sealed.nonce);

        let _guard = self.lock();
        let mut key_bytes = self.load_master_key()?.ok_or_else(key_unavailable_error)?;
        let key = aead_key(&mut key_bytes)?;

        let mut buffer = sealed.ciphertext.clone();
        let plaintext = key
            .open_in_place(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(item_id.as_bytes()),
                buffer.as_mut_slice(),
            )
            .map_err(|_| decrypt_error())?;
        let opened = plaintext.to_vec();
        // The in-place buffer still holds the plaintext copy: wipe it.
        buffer.fill(0);
        Ok(opened)
    }

    // ------------------------------------------------------------------
    // Master-key handling
    // ------------------------------------------------------------------

    fn lock(&self) -> MutexGuard<'_, ()> {
        // A panicking test thread must not poison the vault for the rest of the
        // process.
        self.lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Read the master key; `Ok(None)` means the key file does not exist yet.
    fn load_master_key(&self) -> Result<Option<[u8; VAULT_KEY_BYTES]>> {
        let bytes = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(key_unavailable_error()),
        };
        let text = String::from_utf8(bytes).map_err(|_| key_unavailable_error())?;
        let payload: KeyFilePayload =
            serde_json::from_str(&text).map_err(|_| key_unavailable_error())?;
        if payload.version != KEY_FILE_VERSION || payload.key_id != VAULT_KEY_ID {
            return Err(key_unavailable_error());
        }
        let protected = BASE64
            .decode(payload.protected.as_bytes())
            .map_err(|_| key_unavailable_error())?;
        let mut raw = self
            .store
            .unprotect(&protected)
            .map_err(|_| key_unavailable_error())?;
        let key: [u8; VAULT_KEY_BYTES] = raw
            .as_slice()
            .try_into()
            .map_err(|_| key_unavailable_error())?;
        // The unprotected copy must not linger in the allocator.
        raw.fill(0);
        Ok(Some(key))
    }

    /// Generate and persist a new master key.
    ///
    /// If another process created the key file first, that key wins: the local
    /// candidate is discarded and the stored key is returned, so a secret is
    /// never sealed with a key that is about to be replaced.
    fn create_master_key(&self) -> Result<[u8; VAULT_KEY_BYTES]> {
        let mut key = [0u8; VAULT_KEY_BYTES];
        SystemRandom::new()
            .fill(&mut key)
            .map_err(|_| store_error("cannot generate a vault key"))?;
        // A platform without a usable store must fail before anything is
        // written, so the error is propagated unchanged (`secret_not_supported`
        // for the null store).
        let protected = match self.store.protect(&key) {
            Ok(protected) => protected,
            Err(error) => {
                key.fill(0);
                return Err(error);
            }
        };
        let payload = KeyFilePayload {
            version: KEY_FILE_VERSION,
            key_id: VAULT_KEY_ID.to_owned(),
            protected: BASE64.encode(protected),
        };
        match self.write_key_file(&payload) {
            Ok(true) => Ok(key),
            Ok(false) => {
                // Someone else published the key first: adopt theirs.
                key.fill(0);
                self.load_master_key()?.ok_or_else(key_unavailable_error)
            }
            Err(error) => {
                key.fill(0);
                Err(error)
            }
        }
    }

    /// Write the key file through a temp file, `fsync`, ACL and a no-clobber
    /// publish. Returns `Ok(false)` when the key file already exists.
    fn write_key_file(&self, payload: &KeyFilePayload) -> Result<bool> {
        let parent = parent_directory(&self.path);
        fs::create_dir_all(parent).map_err(|_| key_write_error())?;

        let temporary = parent.join(format!(".vault-key.{}.tmp", Uuid::now_v7()));
        let mut published = false;
        let outcome = (|| -> Result<bool> {
            let mut bytes = serde_json::to_vec(payload).map_err(|_| key_write_error())?;
            bytes.push(b'\n');
            let mut options = fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.open(&temporary).map_err(|_| key_write_error())?;
            file.write_all(&bytes).map_err(|_| key_write_error())?;
            file.sync_all().map_err(|_| key_write_error())?;
            drop(file);
            // Protect the temporary file *before* it becomes the live key: the
            // hard link shares the file's own DACL.
            self.restrict(&temporary)?;
            // A hard link fails instead of replacing an existing key, so two
            // processes creating the key at the same time cannot overwrite each
            // other and strand the secrets sealed with the loser's key.
            match fs::hard_link(&temporary, &self.path) {
                Ok(()) => {}
                Err(error) if error.kind() == ErrorKind::AlreadyExists => return Ok(false),
                Err(_) => return Err(key_write_error()),
            }
            published = true;
            self.restrict(&self.path)?;
            Ok(true)
        })();

        let _ = fs::remove_file(&temporary);
        if outcome.is_err() && published {
            // Never keep a key file whose ACL could not be verified.
            let _ = fs::remove_file(&self.path);
        }
        outcome
    }

    /// Apply the private file ACL, treating `Unsupported` as a failure.
    fn restrict(&self, path: &Path) -> Result<()> {
        match self.acl.restrict_file(path) {
            Ok(AclOutcome::Hardened) => Ok(()),
            // Never leak the underlying ACL error: it can carry a path.
            Ok(AclOutcome::Unsupported) | Err(_) => Err(store_error(
                "cannot restrict the vault key to the current user",
            )),
        }
    }
}

/// Insert or replace the one secret of `item_id` inside the caller's
/// transaction.
///
/// The existing row keeps its `id` and `created_at`; `key_id`, `nonce`,
/// `ciphertext` and `updated_at` are overwritten.
///
/// # Errors
///
/// `validation_error` for a malformed `id`/`item_id`, or `storage_error` when
/// SQLite rejects the write (for example a missing item or a violated `CHECK`).
pub fn upsert_secret(
    transaction: &Transaction<'_>,
    id: &str,
    item_id: &str,
    sealed: &SealedSecret,
) -> Result<()> {
    validate_id(id, "id")?;
    validate_item_id(item_id)?;
    let now = Utc::now().timestamp_micros();
    transaction
        .execute(
            "INSERT INTO secrets(id, item_id, key_id, nonce, ciphertext, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(item_id) DO UPDATE SET
                 key_id = excluded.key_id,
                 nonce = excluded.nonce,
                 ciphertext = excluded.ciphertext,
                 updated_at = excluded.updated_at",
            params![
                id,
                item_id,
                sealed.key_id.as_str(),
                sealed.nonce.as_slice(),
                sealed.ciphertext.as_slice(),
                now,
                now
            ],
        )
        .map_err(|error| IwError::storage(format!("failed to write the secret: {error}")))?;
    Ok(())
}

/// The stored secret of one item; `Ok(None)` when absent.
///
/// # Errors
///
/// `storage_error` when the row cannot be read.
pub fn secret_for_item(connection: &Connection, item_id: &str) -> Result<Option<StoredSecret>> {
    connection
        .query_row(
            "SELECT id, item_id, key_id, nonce, ciphertext, created_at, updated_at
             FROM secrets WHERE item_id = ?1",
            params![item_id],
            |row| {
                Ok(StoredSecret {
                    id: row.get(0)?,
                    item_id: row.get(1)?,
                    key_id: row.get(2)?,
                    nonce: row.get(3)?,
                    ciphertext: row.get(4)?,
                    created_at: row.get(5)?,
                    updated_at: row.get(6)?,
                })
            },
        )
        .optional()
        .map_err(|error| IwError::storage(format!("failed to read the secret: {error}")))
}

/// Delete one item's secret; returns whether a row was removed.
///
/// # Errors
///
/// `storage_error` when the row cannot be deleted.
pub fn delete_secret_for_item(transaction: &Transaction<'_>, item_id: &str) -> Result<bool> {
    let removed = transaction
        .execute("DELETE FROM secrets WHERE item_id = ?1", params![item_id])
        .map_err(|error| IwError::storage(format!("failed to delete the secret: {error}")))?;
    Ok(removed > 0)
}

/// The subset of `item_ids` that have a secret (batched, chunks of 64).
///
/// Duplicate requested ids are collapsed and a missing secret is simply absent
/// from the result.
///
/// # Errors
///
/// `storage_error` when the ownership rows cannot be read.
pub fn items_with_secret(connection: &Connection, item_ids: &[ItemId]) -> Result<BTreeSet<ItemId>> {
    let mut requested: BTreeMap<String, ItemId> = BTreeMap::new();
    for id in item_ids {
        requested.entry(id.to_string()).or_insert(*id);
    }
    let keys: Vec<String> = requested.keys().cloned().collect();
    let mut found = BTreeSet::new();
    for chunk in keys.chunks(ITEM_LOOKUP_BATCH) {
        let placeholders = vec!["?"; chunk.len()].join(", ");
        let sql = format!("SELECT item_id FROM secrets WHERE item_id IN ({placeholders})");
        let mut statement = connection.prepare(&sql).map_err(|error| {
            IwError::storage(format!(
                "failed to prepare a secret ownership lookup: {error}"
            ))
        })?;
        let rows = statement
            .query_map(params_from_iter(chunk.iter().map(String::as_str)), |row| {
                row.get::<_, String>(0)
            })
            .map_err(|error| {
                IwError::storage(format!("failed to read secret ownership: {error}"))
            })?;
        for row in rows {
            let stored = row.map_err(|error| {
                IwError::storage(format!("failed to read a secret ownership row: {error}"))
            })?;
            if let Some(id) = requested.get(&stored) {
                found.insert(*id);
            }
        }
    }
    Ok(found)
}

// ---------------------------------------------------------------------------
// On-disk key representation
// ---------------------------------------------------------------------------

/// Key file v1: the protected master key plus its stable key id.
#[derive(Serialize, Deserialize)]
struct KeyFilePayload {
    version: u32,
    key_id: String,
    protected: String,
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn aead_key(key_bytes: &mut [u8; VAULT_KEY_BYTES]) -> Result<LessSafeKey> {
    let unbound = UnboundKey::new(&AES_256_GCM, &key_bytes[..]);
    // The local copy is no longer needed once `ring` owns (or rejects) the key
    // material.
    key_bytes.fill(0);
    Ok(LessSafeKey::new(
        unbound.map_err(|_| key_unavailable_error())?,
    ))
}

fn validate_id(value: &str, field: &str) -> Result<()> {
    if value.len() != ID_BYTES {
        return Err(IwError::validation(
            field,
            format!("{field} must be 36 characters"),
        ));
    }
    Ok(())
}

fn validate_item_id(item_id: &str) -> Result<()> {
    validate_id(item_id, "item_id")
}

fn parent_directory(path: &Path) -> &Path {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

fn store_error(message: impl Into<String>) -> IwError {
    IwError::new(ErrorCode::SecretStoreError, message)
}

fn key_write_error() -> IwError {
    store_error("cannot write the vault key")
}

fn key_unavailable_error() -> IwError {
    store_error("the vault key is unavailable").with_detail("reason", "key_unavailable")
}

fn decrypt_error() -> IwError {
    store_error("cannot decrypt the stored secret").with_detail("reason", "decrypt_failed")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::SecretStoreKind;

    /// Reversible stand-in for DPAPI: a marker byte plus an XOR with 0x5A.
    struct FakeSecretStore;

    impl SecretStore for FakeSecretStore {
        fn kind(&self) -> SecretStoreKind {
            SecretStoreKind::DpapiCurrentUser
        }

        fn protect(&self, plaintext: &[u8]) -> Result<Vec<u8>> {
            let mut out = vec![0xA5];
            out.extend(plaintext.iter().map(|byte| byte ^ 0x5A));
            Ok(out)
        }

        fn unprotect(&self, ciphertext: &[u8]) -> Result<Vec<u8>> {
            assert_eq!(ciphertext.first(), Some(&0xA5), "fake store marker");
            Ok(ciphertext[1..].iter().map(|byte| byte ^ 0x5A).collect())
        }
    }

    struct HardenedAcl;

    impl DirAcl for HardenedAcl {
        fn harden_dir(&self, _dir: &Path) -> Result<AclOutcome> {
            Ok(AclOutcome::Hardened)
        }

        fn restrict_file(&self, _file: &Path) -> Result<AclOutcome> {
            Ok(AclOutcome::Hardened)
        }

        fn current_sddl(&self, _path: &Path) -> Result<Option<String>> {
            Ok(None)
        }
    }

    fn vault(root: &Path) -> Vault {
        Vault::with_platform(root, Box::new(FakeSecretStore), Box::new(HardenedAcl))
    }

    #[test]
    fn rejected_ids_and_plaintexts_never_echo_their_value() {
        let error = validate_item_id("not-a-uuid").expect_err("reject");
        assert_eq!(error.code(), ErrorCode::ValidationError);
        assert_eq!(error.details()["field"], "item_id");
        assert!(!error.message().contains("not-a-uuid"));

        let error = validate_id(&"x".repeat(40), "id").expect_err("reject");
        assert_eq!(error.details()["field"], "id");
    }

    #[test]
    fn debug_output_never_contains_the_ciphertext_or_nonce_bytes() {
        let sealed = SealedSecret {
            key_id: VAULT_KEY_ID.to_owned(),
            nonce: vec![0xC1; VAULT_NONCE_BYTES],
            ciphertext: vec![0xD2; 40],
        };
        let rendered = format!("{sealed:?}");
        assert!(rendered.contains("ciphertext_bytes: 40"), "{rendered}");
        assert!(!rendered.contains("210"), "{rendered}");
        assert!(!rendered.contains("193"), "{rendered}");

        let stored = StoredSecret {
            id: "11111111-1111-4111-8111-111111111111".to_owned(),
            item_id: "22222222-2222-4222-8222-222222222222".to_owned(),
            key_id: VAULT_KEY_ID.to_owned(),
            nonce: sealed.nonce.clone(),
            ciphertext: sealed.ciphertext.clone(),
            created_at: 1,
            updated_at: 2,
        };
        let rendered = format!("{stored:?}");
        assert!(rendered.contains("ciphertext_bytes: 40"), "{rendered}");
        assert!(!rendered.contains("210"), "{rendered}");
    }

    /// A scratch directory that is writable even when the OS temp root is not
    /// (locked-down CI): cargo's per-target scratch dir, else the build tree.
    fn scratch_dir() -> PathBuf {
        let root = std::env::var_os("CARGO_TARGET_TMPDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .ancestors()
                    .nth(2)
                    .unwrap_or_else(|| Path::new("."))
                    .join("target")
                    .join("testkit-tmp")
            });
        let dir = root.join(format!("infoworld-vault-unit-{}", Uuid::now_v7()));
        fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    #[test]
    fn a_second_key_creation_adopts_the_existing_key_instead_of_overwriting_it() {
        let dir = scratch_dir();
        let vault = vault(&dir);

        let first = vault.create_master_key().expect("create the key");
        let bytes = fs::read(vault.key_path()).expect("key file");

        // A second process (or a second call) must never replace the published
        // key: the secrets sealed with the first one would become undecryptable.
        let second = vault.create_master_key().expect("adopt the existing key");
        assert_eq!(first, second, "the stored key wins");
        assert_eq!(bytes, fs::read(vault.key_path()).expect("key file"));

        let sealed = vault
            .seal("33333333-3333-4333-8333-333333333333", b"secret")
            .expect("seal");
        assert_eq!(
            vault
                .open("33333333-3333-4333-8333-333333333333", &sealed)
                .expect("open"),
            b"secret"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
