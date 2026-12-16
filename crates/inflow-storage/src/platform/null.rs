//! Fail-closed implementations for targets without a platform secret store or
//! ACL model (M1, task A4).
//!
//! These types are compiled on **every** target so a Windows-only CI run still
//! type-checks them; only [`super::default_secret_store`] and
//! [`super::default_dir_acl`] choose between them and the Windows versions.
//!
//! The rule they encode is plan §4.3's "空实现不能变成不安全的实现": no
//! plaintext fallback, no base64-as-encryption, no `chmod`-shaped imitation of a
//! Windows DACL. Protect and unprotect fail with `secret_not_supported`; ACL
//! calls report [`AclOutcome::Unsupported`] so the caller refuses to start
//! writing (plan §9, invariant 17).

use std::path::Path;

use inflow_domain::{ErrorCode, IwError, Result};

use super::{AclOutcome, DirAcl, SecretStore, SecretStoreKind};

/// A [`SecretStore`] that cannot protect anything and says so.
#[derive(Debug, Clone, Copy, Default)]
pub struct UnavailableSecretStore;

impl SecretStore for UnavailableSecretStore {
    fn kind(&self) -> SecretStoreKind {
        SecretStoreKind::Unavailable
    }

    fn protect(&self, _plaintext: &[u8]) -> Result<Vec<u8>> {
        Err(not_supported())
    }

    fn unprotect(&self, _ciphertext: &[u8]) -> Result<Vec<u8>> {
        Err(not_supported())
    }
}

fn not_supported() -> IwError {
    IwError::new(
        ErrorCode::SecretNotSupported,
        "the platform has no secret store; credentials cannot be protected",
    )
}

/// A [`DirAcl`] that neither hardens nor restricts, and never claims to.
#[derive(Debug, Clone, Copy, Default)]
pub struct UnsupportedDirAcl;

impl DirAcl for UnsupportedDirAcl {
    fn harden_dir(&self, _dir: &Path) -> Result<AclOutcome> {
        Ok(AclOutcome::Unsupported)
    }

    fn restrict_file(&self, _file: &Path) -> Result<AclOutcome> {
        Ok(AclOutcome::Unsupported)
    }

    fn current_sddl(&self, _path: &Path) -> Result<Option<String>> {
        Ok(None)
    }
}

/// Targets without OS UI language APIs return an empty preference list.
#[cfg_attr(any(windows, unix), allow(dead_code))]
pub(crate) fn preferred_ui_languages() -> Vec<String> {
    Vec::new()
}
