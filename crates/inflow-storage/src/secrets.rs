//! Provider API keys in `secrets.json` (M1, task A4).
//!
//! Only non-secret configuration belongs in SQLite. Per-provider model API keys
//! live in `<active data dir>/secrets.json`, encrypted by the platform
//! [`SecretStore`] (DPAPI `CurrentUser` on Windows), and are handed straight to
//! the HTTP client when a request is made. The public surface never returns a
//! key: [`SecretFile::api_key_configured`] answers "is there one", and
//! [`SecretFile::read_provider_api_key`] exists for in-process provider wiring
//! only (plan §9, invariant 10).
//!
//! File format (v1):
//!
//! ```json
//! {"version":1,"entries":{"llm_api_key:<provider>":{"kind":"dpapi_current_user","data":"<base64>"}}}
//! ```
//!
//! `kind` is the [`SecretStoreKind::as_str`] that produced the payload. Reading
//! an entry whose kind is anything else fails with `secret_not_supported` — the
//! file is never a channel for plaintext keys, not even for a legacy or
//! foreign entry.
//!
//! Each saved provider owns `llm_api_key:<provider_id>`. The pre-multi-provider
//! slot [`API_KEY_SECRET_NAME`] is kept as a legacy entry and can be *copied*
//! into the first provider that needs it ([`SecretFile::migrate_legacy_api_key`]
//! never deletes it).

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use inflow_domain::limits;
use inflow_domain::{ErrorCode, IwError, Result};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::platform::{
    default_dir_acl, default_secret_store, AclOutcome, DirAcl, SecretStore, SecretStoreKind,
};

/// Prefix of a per-provider secret name.
pub const PROVIDER_SECRET_PREFIX: &str = "llm_api_key:";

/// Name of the legacy single-provider slot (kept, never migrated away).
pub const API_KEY_SECRET_NAME: &str = "llm_api_key";

/// Secret slot for the optional DeepSeek Web Tools (`fetch`) API key.
pub const WEB_TOOLS_DEEPSEEK_SECRET_NAME: &str = "web_tools_api_key:deepseek";

/// Prefix of a per-subscription encrypted credential slot (`subscription_secret:<uuid>`).
pub const SUBSCRIPTION_SECRET_PREFIX: &str = "subscription_secret:";

/// Only version accepted by [`SecretFile`].
const SECRETS_VERSION: u32 = 1;

const API_KEY_FIELD: &str = "api_key";
const PROVIDER_ID_FIELD: &str = "provider_id";

/// Return the per-provider storage name, rejecting unsafe provider ids.
///
/// The id becomes part of a JSON object key, so it is restricted to the same
/// character set the settings layer enforces (`^[a-z][a-z0-9_-]{0,63}$`);
/// invalid values produce a `validation_error` that never echoes the rejected
/// text.
pub fn provider_secret_name(provider_id: &str) -> Result<String> {
    if !is_valid_provider_id(provider_id) {
        return Err(IwError::validation(
            PROVIDER_ID_FIELD,
            "provider_id is invalid",
        ));
    }
    Ok(format!("{PROVIDER_SECRET_PREFIX}{provider_id}"))
}

/// Return the per-subscription storage name, rejecting non-UUID ids without
/// echoing the invalid text.
pub fn subscription_secret_name(subscription_id: &str) -> Result<String> {
    let parsed = Uuid::parse_str(subscription_id.trim())
        .map_err(|_| IwError::validation("subscription_id", "subscription_id is invalid"))?;
    Ok(format!(
        "{SUBSCRIPTION_SECRET_PREFIX}{}",
        parsed.hyphenated()
    ))
}

/// Validate a serialized subscription credential payload without echoing it.
///
/// Accepts compact JSON or plain secret values up to `2 * MAX_API_KEY_CHARS`
/// while rejecting whitespace-only payloads and embedded NUL, CR or LF bytes.
pub fn validate_subscription_secret(value: &str) -> Result<()> {
    if value.trim().is_empty() {
        return Err(IwError::validation(
            "credential",
            "subscription credential must not be whitespace",
        ));
    }
    let max_chars = limits::MAX_API_KEY_CHARS * 2;
    if value.chars().count() > max_chars {
        return Err(IwError::validation(
            "credential",
            format!("subscription credential must be at most {max_chars} characters"),
        ));
    }
    if value.contains(['\0', '\r', '\n']) {
        return Err(IwError::validation(
            "credential",
            "subscription credential contains invalid characters",
        ));
    }
    Ok(())
}

/// Validate a credential without ever including its value in an error.
///
/// Mirrors `src/infoworld/storage/secrets.py:validate_api_key`: whitespace-only
/// values, values longer than [`limits::MAX_API_KEY_CHARS`], and embedded NUL,
/// CR or LF are rejected. The message names the rule, never the value.
pub fn validate_api_key(value: &str) -> Result<()> {
    if value.trim().is_empty() {
        return Err(IwError::validation(
            API_KEY_FIELD,
            "api_key must not be whitespace",
        ));
    }
    if value.chars().count() > limits::MAX_API_KEY_CHARS {
        return Err(IwError::validation(
            API_KEY_FIELD,
            format!(
                "api_key must be at most {} characters",
                limits::MAX_API_KEY_CHARS
            ),
        ));
    }
    if value.contains(['\0', '\r', '\n']) {
        return Err(IwError::validation(
            API_KEY_FIELD,
            "api_key contains invalid characters",
        ));
    }
    Ok(())
}

/// A `secrets.json` file: encrypted entries plus the store that protects them.
pub struct SecretFile {
    path: PathBuf,
    store: Box<dyn SecretStore>,
    acl: Box<dyn DirAcl>,
    lock: Mutex<()>,
}

impl SecretFile {
    /// Wrap `path`, using the platform secret store and ACL implementation.
    ///
    /// Nothing is read or written here, so a missing file is fine: the first
    /// read returns `Ok(None)` and the first write creates it.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            store: default_secret_store(),
            acl: default_dir_acl(),
            lock: Mutex::new(()),
        }
    }

    /// Where the file lives (never its contents).
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Return one provider's plaintext key for in-process provider wiring only.
    ///
    /// A missing file or a missing provider entry is `Ok(None)`. A damaged
    /// entry, a failed decryption or an unsupported `kind` is an error — never
    /// an empty string and never the raw bytes.
    pub fn read_provider_api_key(&self, provider_id: &str) -> Result<Option<String>> {
        let name = provider_secret_name(provider_id)?;
        self.read_named_entry(&name)
    }

    /// Save or replace one provider's key without echoing it.
    pub fn write_provider_api_key(&self, provider_id: &str, value: &str) -> Result<()> {
        let name = provider_secret_name(provider_id)?;
        self.write_named_entry(name, value)
    }

    /// Delete one provider's key; the legacy slot is left untouched.
    ///
    /// Idempotent: removing a provider that has no entry does not rewrite the
    /// file (and therefore does not create one).
    pub fn clear_provider_api_key(&self, provider_id: &str) -> Result<()> {
        let name = provider_secret_name(provider_id)?;
        self.clear_named_entry(&name)
    }

    /// Whether a provider has a stored key, without decrypting or returning it.
    pub fn api_key_configured(&self, provider_id: &str) -> Result<bool> {
        let name = provider_secret_name(provider_id)?;
        self.named_entry_configured(&name)
    }

    /// Return the configured DeepSeek Web Tools API key for in-process `fetch` calls only.
    pub fn read_deepseek_web_tools_api_key(&self) -> Result<Option<String>> {
        self.read_named_entry(WEB_TOOLS_DEEPSEEK_SECRET_NAME)
    }

    /// Save or replace the DeepSeek Web Tools API key without echoing it.
    pub fn write_deepseek_web_tools_api_key(&self, value: &str) -> Result<()> {
        self.write_named_entry(WEB_TOOLS_DEEPSEEK_SECRET_NAME.to_owned(), value)
    }

    /// Delete the DeepSeek Web Tools API key (idempotent when already absent).
    pub fn clear_deepseek_web_tools_api_key(&self) -> Result<()> {
        self.clear_named_entry(WEB_TOOLS_DEEPSEEK_SECRET_NAME)
    }

    /// Whether the DeepSeek Web Tools API key is present without decrypting it.
    pub fn deepseek_web_tools_api_key_configured(&self) -> Result<bool> {
        self.named_entry_configured(WEB_TOOLS_DEEPSEEK_SECRET_NAME)
    }

    /// Return one subscription's serialized encrypted credential for in-process connector use only.
    pub fn read_subscription_secret(&self, subscription_id: &str) -> Result<Option<String>> {
        let name = subscription_secret_name(subscription_id)?;
        self.read_named_entry_with(&name, validate_subscription_secret)
    }

    /// Save or replace one subscription's credential without echoing it.
    pub fn write_subscription_secret(&self, subscription_id: &str, value: &str) -> Result<()> {
        let name = subscription_secret_name(subscription_id)?;
        self.write_named_entry_with(name, value, validate_subscription_secret)
    }

    /// Delete one subscription's credential slot (idempotent when already absent).
    pub fn clear_subscription_secret(&self, subscription_id: &str) -> Result<()> {
        let name = subscription_secret_name(subscription_id)?;
        self.clear_named_entry(&name)
    }

    /// Whether a subscription has a stored credential, without decrypting or returning it.
    pub fn subscription_secret_configured(&self, subscription_id: &str) -> Result<bool> {
        let name = subscription_secret_name(subscription_id)?;
        self.named_entry_configured(&name)
    }

    /// Copy the legacy `llm_api_key` entry into a provider slot when it is absent.
    ///
    /// The legacy entry is *copied*, never moved or deleted, so an older core
    /// can still read it. The opaque (already protected) entry is copied without
    /// being decoded. Returns `true` only when a new provider entry was written,
    /// which makes the call idempotent.
    pub fn migrate_legacy_api_key(&self, provider_id: &str) -> Result<bool> {
        let name = provider_secret_name(provider_id)?;
        let _guard = self.lock();
        let mut payload = self.read_payload()?;
        if payload.entries.contains_key(&name) {
            return Ok(false);
        }
        let Some(legacy) = payload.entries.get(API_KEY_SECRET_NAME).cloned() else {
            return Ok(false);
        };
        payload.entries.insert(name, legacy);
        self.write_payload(&payload)?;
        Ok(true)
    }

    // ------------------------------------------------------------------
    // Internals
    // ------------------------------------------------------------------

    fn read_named_entry(&self, name: &str) -> Result<Option<String>> {
        self.read_named_entry_with(name, validate_api_key)
    }

    fn read_named_entry_with<F>(&self, name: &str, validator: F) -> Result<Option<String>>
    where
        F: Fn(&str) -> Result<()>,
    {
        let _guard = self.lock();
        let payload = self.read_payload()?;
        match payload.entries.get(name) {
            None => Ok(None),
            Some(entry) => self.decode_entry_with(entry, validator).map(Some),
        }
    }

    fn write_named_entry(&self, name: String, value: &str) -> Result<()> {
        self.write_named_entry_with(name, value, validate_api_key)
    }

    fn write_named_entry_with<F>(&self, name: String, value: &str, validator: F) -> Result<()>
    where
        F: FnOnce(&str) -> Result<()>,
    {
        validator(value)?;
        let entry = self.encode_entry(value)?;

        let _guard = self.lock();
        let mut payload = self.read_payload()?;
        payload.entries.insert(name, entry);
        self.write_payload(&payload)
    }

    fn clear_named_entry(&self, name: &str) -> Result<()> {
        let _guard = self.lock();
        let mut payload = self.read_payload()?;
        if payload.entries.remove(name).is_none() {
            return Ok(());
        }
        self.write_payload(&payload)
    }

    fn named_entry_configured(&self, name: &str) -> Result<bool> {
        let _guard = self.lock();
        Ok(self.read_payload()?.entries.contains_key(name))
    }

    fn lock(&self) -> MutexGuard<'_, ()> {
        // A panicking test/thread must not poison the credential file for the
        // rest of the process.
        self.lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Protect one value into the on-disk entry representation.
    fn encode_entry(&self, value: &str) -> Result<SecretEntry> {
        let kind = self.store.kind();
        if kind == SecretStoreKind::Unavailable {
            return Err(IwError::new(
                ErrorCode::SecretNotSupported,
                "the platform has no secret store; credentials cannot be protected",
            ));
        }
        let protected = self.store.protect(value.as_bytes())?;
        Ok(SecretEntry {
            kind: kind.as_str().to_owned(),
            data: BASE64.encode(protected),
        })
    }

    /// Decrypt and validate one entry; refuses anything not protected by the
    /// active platform store.
    fn decode_entry_with<F>(&self, entry: &SecretEntry, validator: F) -> Result<String>
    where
        F: FnOnce(&str) -> Result<()>,
    {
        let expected_kind = self.store.kind();
        if expected_kind == SecretStoreKind::Unavailable || entry.kind != expected_kind.as_str() {
            return Err(IwError::new(
                ErrorCode::SecretNotSupported,
                "the model credential uses an unsupported protection scheme",
            ));
        }
        let raw = BASE64
            .decode(entry.data.as_bytes())
            .map_err(|_| invalid_entry())?;
        let plaintext = self.store.unprotect(&raw)?;
        let value = String::from_utf8(plaintext).map_err(|_| invalid_entry())?;
        validator(&value).map_err(|_| invalid_entry())?;
        Ok(value)
    }

    /// Read the file, treating "absent" as an empty v1 payload.
    ///
    /// Messages never include file contents (they may contain a credential), so
    /// a corrupt file reports a stable `secret_store_error` only.
    fn read_payload(&self) -> Result<SecretsPayload> {
        let bytes = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(SecretsPayload::empty());
            }
            Err(_) => return Err(store_error("cannot read the model credential store")),
        };
        let text = String::from_utf8(bytes)
            .map_err(|_| store_error("the model credential store has an invalid format"))?;
        let payload: SecretsPayload = serde_json::from_str(&text)
            .map_err(|_| store_error("the model credential store has an invalid format"))?;
        if payload.version != SECRETS_VERSION {
            return Err(
                store_error("the model credential store has an invalid format")
                    .with_detail("expected_version", SECRETS_VERSION),
            );
        }
        Ok(payload)
    }

    /// Write the payload through a temp file + `fsync` + `rename`, restricting
    /// the ACL before and after the move.
    fn write_payload(&self, payload: &SecretsPayload) -> Result<()> {
        let parent = parent_directory(&self.path);
        fs::create_dir_all(parent).map_err(|_| write_error())?;

        let temporary = parent.join(format!(".secrets.{}.tmp", Uuid::now_v7()));
        let outcome = (|| -> Result<()> {
            let mut bytes = serde_json::to_vec(payload).map_err(|_| write_error())?;
            bytes.push(b'\n');
            let mut options = fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.open(&temporary).map_err(|_| write_error())?;
            file.write_all(&bytes).map_err(|_| write_error())?;
            file.sync_all().map_err(|_| write_error())?;
            drop(file);
            // Protect the temporary file *before* it becomes the live store:
            // renaming preserves the file's own DACL.
            self.restrict(&temporary)?;
            fs::rename(&temporary, &self.path).map_err(|_| write_error())?;
            self.restrict(&self.path)?;
            Ok(())
        })();

        if outcome.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        outcome
    }

    /// Apply the private file ACL, treating `Unsupported` as a failure: a
    /// credential file that is readable by other local users must not be kept.
    fn restrict(&self, path: &Path) -> Result<()> {
        match self.acl.restrict_file(path) {
            Ok(AclOutcome::Hardened) => Ok(()),
            // Never leak the underlying ACL error: it can carry a path.
            Ok(AclOutcome::Unsupported) | Err(_) => Err(IwError::new(
                ErrorCode::SecretStoreError,
                "cannot restrict the model credential store to the current user",
            )),
        }
    }
}

// ---------------------------------------------------------------------------
// On-disk representation
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize, Deserialize)]
struct SecretsPayload {
    version: u32,
    entries: BTreeMap<String, SecretEntry>,
}

impl SecretsPayload {
    fn empty() -> Self {
        Self {
            version: SECRETS_VERSION,
            entries: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SecretEntry {
    kind: String,
    data: String,
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn is_valid_provider_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    let Some((first, rest)) = bytes.split_first() else {
        return false;
    };
    if !first.is_ascii_lowercase() || bytes.len() > limits::MAX_PROVIDER_ID_LENGTH {
        return false;
    }
    rest.iter().all(|byte| {
        byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'_' || *byte == b'-'
    })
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

fn write_error() -> IwError {
    store_error("cannot write the model credential store")
}

fn invalid_entry() -> IwError {
    store_error("the model credential entry is invalid")
}
