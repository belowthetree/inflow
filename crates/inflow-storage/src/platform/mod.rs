//! Platform capabilities behind traits (M1, task A4).
//!
//! `SecretStore` (DPAPI) and `DirAcl` (SDDL) have a real Windows implementation
//! and a null implementation everywhere else. The null implementation must fail
//! closed: a secret save returns `secret_not_supported`, never plaintext on disk.
//!
//! Both traits exist so Windows-only Win32 calls stay in exactly one file each
//! (plan §4.3, option B): callers always face the trait, `cfg` never leaks into
//! `inflow-core`. The null types are compiled on **every** target, not just
//! non-Windows ones, so they are type-checked by the Windows CI run as well;
//! only [`default_secret_store`] and [`default_dir_acl`] switch on `cfg`.
//!
//! The third trait of plan §4.3 (`OcrEngine`) belongs to `inflow-parsing` (M3) and
//! is not part of `inflow-storage`.

use std::path::Path;

use inflow_domain::Result;

/// Which platform facility backs the `secrets.json` payloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretStoreKind {
    /// Windows DPAPI in `CurrentUser` scope: only this user on this machine can
    /// decrypt a payload. The wire string is stored in `secrets.json`.
    DpapiCurrentUser,
    /// macOS login Keychain KEK + `ring` AES-256-GCM envelope encryption.
    MacosKeychainAead,
    /// No platform secret store exists; every protect/unprotect call fails.
    Unavailable,
}

impl SecretStoreKind {
    /// The stable wire string used as the `kind` field of a `secrets.json` entry.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::DpapiCurrentUser => "dpapi_current_user",
            Self::MacosKeychainAead => "macos_keychain_aead",
            Self::Unavailable => "unavailable",
        }
    }
}

impl std::fmt::Display for SecretStoreKind {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Symmetric protection of small credential payloads.
///
/// A real implementation must bind the ciphertext to the current user (DPAPI
/// `CurrentUser` does); an implementation that cannot do so must fail rather
/// than pass bytes through unchanged (plan §4.3, "空实现不能变成不安全的实现").
pub trait SecretStore: Send + Sync {
    /// Which facility this store uses; written into every `secrets.json` entry.
    fn kind(&self) -> SecretStoreKind;

    /// Encrypt `plaintext` (UTF-8 API-key bytes in practice) for this user.
    fn protect(&self, plaintext: &[u8]) -> Result<Vec<u8>>;

    /// Decrypt bytes previously produced by [`SecretStore::protect`].
    fn unprotect(&self, ciphertext: &[u8]) -> Result<Vec<u8>>;
}

/// Result of applying a discretionary ACL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AclOutcome {
    /// The ACL was applied and read back as exactly SYSTEM + the current user.
    Hardened,
    /// The platform has no ACL model here; callers that must be private have to
    /// treat this as a failure to start writing (plan §9, invariant 17).
    Unsupported,
}

/// Restrict a data directory (and the files inside it) to the current user.
///
/// `harden_dir` grants full control to SYSTEM and the current user with
/// `OI`/`CI` inheritance so files created later inherit the private DACL;
/// `restrict_file` protects a single secret-bearing file without inheritable
/// entries. Both verify the result by reading the DACL back and return
/// `runtime_acl_error` when the observable state is not what was requested.
pub trait DirAcl: Send + Sync {
    /// Apply the private directory DACL and verify it.
    fn harden_dir(&self, dir: &Path) -> Result<AclOutcome>;

    /// Apply the private file DACL and verify it.
    fn restrict_file(&self, file: &Path) -> Result<AclOutcome>;

    /// The effective DACL rendered as SDDL, for diagnostics and tests.
    ///
    /// Returns `Ok(None)` when the DACL cannot be read (for example because the
    /// path does not exist); this is a status query, never a security decision.
    fn current_sddl(&self, path: &Path) -> Result<Option<String>>;
}

pub mod null;

#[cfg(unix)]
pub mod unix;

#[cfg(target_os = "macos")]
pub mod macos;

#[cfg(windows)]
pub mod win;

/// The platform secret store for this target.
///
/// Windows returns the DPAPI `CurrentUser` store; every other target returns
/// [`null::UnavailableSecretStore`], which rejects both directions with
/// `secret_not_supported`.
#[cfg(windows)]
pub fn default_secret_store() -> Box<dyn SecretStore> {
    Box::new(win::DpapiSecretStore)
}

/// The platform secret store for this target.
///
/// Windows returns the DPAPI `CurrentUser` store; every other target returns
/// [`null::UnavailableSecretStore`], which rejects both directions with
/// `secret_not_supported`.
#[cfg(target_os = "macos")]
pub fn default_secret_store() -> Box<dyn SecretStore> {
    Box::new(macos::MacosKeychainSecretStore)
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn default_secret_store() -> Box<dyn SecretStore> {
    Box::new(null::UnavailableSecretStore)
}

/// The platform directory/file ACL implementation for this target.
///
/// Windows returns the SDDL implementation; every other target returns
/// [`null::UnsupportedDirAcl`], which reports [`AclOutcome::Unsupported`] so a
/// caller that needs a private directory refuses to continue.
#[cfg(windows)]
pub fn default_dir_acl() -> Box<dyn DirAcl> {
    Box::new(win::WindowsDirAcl)
}

/// The platform directory/file ACL implementation for this target.
///
/// Windows returns the SDDL implementation; every other target returns
/// [`null::UnsupportedDirAcl`], which reports [`AclOutcome::Unsupported`] so a
/// caller that needs a private directory refuses to continue.
#[cfg(unix)]
pub fn default_dir_acl() -> Box<dyn DirAcl> {
    Box::new(unix::UnixDirAcl)
}

#[cfg(not(any(windows, unix)))]
pub fn default_dir_acl() -> Box<dyn DirAcl> {
    Box::new(null::UnsupportedDirAcl)
}

/// Parse a Windows double-NUL-terminated UTF-16 multi-string into non-empty tags.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn parse_double_nul_utf16(buffer: &[u16]) -> Vec<String> {
    let mut out = Vec::new();
    let mut start = 0;
    for (idx, &unit) in buffer.iter().enumerate() {
        if unit == 0 {
            if idx == start {
                break;
            }
            let text = String::from_utf16_lossy(&buffer[start..idx]);
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                out.push(trimmed.to_owned());
            }
            start = idx + 1;
        }
    }
    out
}

/// Collect preferred POSIX locale environment variables in standard precedence order.
#[cfg_attr(windows, allow(dead_code))]
pub(crate) fn preferred_ui_languages_from_env<F>(mut get: F) -> Vec<String>
where
    F: FnMut(&str) -> Option<String>,
{
    let mut out = Vec::new();
    for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Some(value) = get(key) {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                out.push(trimmed.to_owned());
            }
        }
    }
    out
}

/// Return the operating system's preferred UI display languages (highest priority first).
///
/// * Windows: `GetUserPreferredUILanguages(MUI_LANGUAGE_NAME)`, falling back to
///   `GetUserDefaultLocaleName` when empty.
/// * macOS: `CFLocaleCopyPreferredLanguages()`.
/// * Other Unix targets: `LC_ALL`, `LC_MESSAGES`, `LANG`.
/// * Other targets: empty vector.
#[cfg(windows)]
#[must_use]
pub fn preferred_ui_languages() -> Vec<String> {
    win::preferred_ui_languages()
}

#[cfg(target_os = "macos")]
#[must_use]
pub fn preferred_ui_languages() -> Vec<String> {
    macos::preferred_ui_languages()
}

#[cfg(all(unix, not(target_os = "macos")))]
#[must_use]
pub fn preferred_ui_languages() -> Vec<String> {
    unix::preferred_ui_languages()
}

#[cfg(not(any(windows, unix)))]
#[must_use]
pub fn preferred_ui_languages() -> Vec<String> {
    null::preferred_ui_languages()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_store_kinds_have_stable_wire_strings() {
        assert_eq!(
            SecretStoreKind::DpapiCurrentUser.as_str(),
            "dpapi_current_user"
        );
        assert_eq!(
            SecretStoreKind::MacosKeychainAead.as_str(),
            "macos_keychain_aead"
        );
        assert_eq!(SecretStoreKind::Unavailable.as_str(), "unavailable");
        assert_eq!(
            SecretStoreKind::DpapiCurrentUser.to_string(),
            "dpapi_current_user"
        );
        assert_eq!(
            SecretStoreKind::MacosKeychainAead.to_string(),
            "macos_keychain_aead"
        );
    }

    #[test]
    fn default_secret_store_reports_the_target_kind() {
        let store = default_secret_store();
        #[cfg(windows)]
        assert_eq!(store.kind(), SecretStoreKind::DpapiCurrentUser);
        #[cfg(target_os = "macos")]
        assert_eq!(store.kind(), SecretStoreKind::MacosKeychainAead);
        #[cfg(not(any(windows, target_os = "macos")))]
        assert_eq!(store.kind(), SecretStoreKind::Unavailable);
    }

    #[test]
    fn null_secret_store_fails_closed_on_every_target() {
        // Compiled on every target so the fail-closed branch is type-checked on
        // Windows too; only the behaviour assertion runs everywhere.
        let store = null::UnavailableSecretStore;
        assert_eq!(store.kind(), SecretStoreKind::Unavailable);
        let protect = store.protect(b"plaintext").expect_err("must refuse");
        assert_eq!(protect.code().as_str(), "secret_not_supported");
        let unprotect = store
            .unprotect(b"ciphertext")
            .expect_err("must refuse to invent a plaintext");
        assert_eq!(unprotect.code().as_str(), "secret_not_supported");
    }

    #[test]
    fn null_dir_acl_reports_unsupported_without_pretending_to_harden() {
        let acl = null::UnsupportedDirAcl;
        assert_eq!(
            acl.harden_dir(Path::new("does-not-matter"))
                .expect("null ACL never errors"),
            AclOutcome::Unsupported
        );
        assert_eq!(
            acl.restrict_file(Path::new("does-not-matter"))
                .expect("null ACL never errors"),
            AclOutcome::Unsupported
        );
        assert_eq!(
            acl.current_sddl(Path::new("does-not-matter"))
                .expect("null ACL never errors"),
            None
        );
    }

    #[test]
    fn parse_double_nul_utf16_splits_and_stops_at_terminator() {
        let mut units: Vec<u16> = Vec::new();
        units.extend("en-US".encode_utf16());
        units.push(0);
        units.extend("zh-Hans-CN".encode_utf16());
        units.push(0);
        units.push(0);
        units.extend("ignored".encode_utf16());
        units.push(0);
        assert_eq!(
            parse_double_nul_utf16(&units),
            vec!["en-US".to_owned(), "zh-Hans-CN".to_owned()]
        );
        assert!(parse_double_nul_utf16(&[]).is_empty());
        assert!(parse_double_nul_utf16(&[0]).is_empty());
        assert!(parse_double_nul_utf16(&[0, 0]).is_empty());
    }

    #[test]
    fn preferred_ui_languages_from_env_preserves_posix_precedence() {
        let tags = preferred_ui_languages_from_env(|key| match key {
            "LC_ALL" => Some("  ".to_owned()),
            "LC_MESSAGES" => Some("zh_CN.UTF-8".to_owned()),
            "LANG" => Some("en_US.UTF-8".to_owned()),
            _ => None,
        });
        assert_eq!(tags, vec!["zh_CN.UTF-8", "en_US.UTF-8"]);
    }

    #[test]
    fn null_preferred_ui_languages_is_empty() {
        assert!(null::preferred_ui_languages().is_empty());
    }
}
