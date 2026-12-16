//! POSIX permission hardening for private data directories and files.

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

use inflow_domain::{ErrorCode, IwError, Result};

use super::{AclOutcome, DirAcl};

const PRIVATE_DIR_MODE: u32 = 0o700;
const PRIVATE_FILE_MODE: u32 = 0o600;
const MODE_PERMISSION_MASK: u32 = 0o777;

/// POSIX [`DirAcl`] implementation enforcing owner-only `0700`/`0600` modes.
#[derive(Debug, Clone, Copy, Default)]
pub struct UnixDirAcl;

impl DirAcl for UnixDirAcl {
    fn harden_dir(&self, dir: &Path) -> Result<AclOutcome> {
        harden_path(dir, PRIVATE_DIR_MODE, true)
    }

    fn restrict_file(&self, file: &Path) -> Result<AclOutcome> {
        harden_path(file, PRIVATE_FILE_MODE, false)
    }

    fn current_sddl(&self, path: &Path) -> Result<Option<String>> {
        Ok(fs::symlink_metadata(path)
            .ok()
            .map(|meta| format!("{:04o}", meta.mode() & MODE_PERMISSION_MASK)))
    }
}

fn acl_error(message: &str) -> IwError {
    IwError::new(ErrorCode::RuntimeAclError, message)
}

fn harden_path(path: &Path, expected_mode: u32, expect_dir: bool) -> Result<AclOutcome> {
    let meta = fs::symlink_metadata(path).map_err(|err| {
        acl_error("failed to inspect path permissions before hardening")
            .with_detail("os_error_kind", format!("{:?}", err.kind()))
    })?;
    verify_target_kind(&meta, expect_dir)?;

    fs::set_permissions(path, fs::Permissions::from_mode(expected_mode)).map_err(|err| {
        acl_error("failed to apply owner-only POSIX permissions")
            .with_detail("os_error_kind", format!("{:?}", err.kind()))
    })?;

    let verified = fs::symlink_metadata(path).map_err(|err| {
        acl_error("failed to read back POSIX permissions after hardening")
            .with_detail("os_error_kind", format!("{:?}", err.kind()))
    })?;
    verify_target_kind(&verified, expect_dir)?;

    let actual_mode = verified.mode() & MODE_PERMISSION_MASK;
    if actual_mode != expected_mode {
        return Err(acl_error("POSIX permission verification failed")
            .with_detail("expected_mode", format!("{expected_mode:04o}"))
            .with_detail("actual_mode", format!("{actual_mode:04o}")));
    }

    // SAFETY: `geteuid()` is always safe to call and requires no pointers.
    let current_uid = unsafe { libc::geteuid() };
    if verified.uid() != current_uid {
        return Err(acl_error(
            "refusing path not owned by the current effective user",
        ));
    }

    Ok(AclOutcome::Hardened)
}

fn verify_target_kind(meta: &fs::Metadata, expect_dir: bool) -> Result<()> {
    if meta.file_type().is_symlink() {
        return Err(acl_error("refusing to apply ACL permissions to a symlink"));
    }
    if expect_dir && !meta.is_dir() {
        return Err(acl_error(
            "expected a directory when hardening directory permissions",
        ));
    }
    if !expect_dir && !meta.is_file() {
        return Err(acl_error(
            "expected a regular file when restricting file permissions",
        ));
    }
    Ok(())
}

/// Read POSIX locale variables (`LC_ALL`, `LC_MESSAGES`, `LANG`) in precedence order.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub(crate) fn preferred_ui_languages() -> Vec<String> {
    super::preferred_ui_languages_from_env(|key| std::env::var(key).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(label: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock is after epoch")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "inflow-unix-acl-{label}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    #[test]
    fn hardens_directories_and_files_and_verifies_readback() {
        let root = unique_temp_dir("harden");
        let dir = root.join("sub");
        fs::create_dir(&dir).expect("create subdir");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).expect("widen dir mode");

        let file = dir.join("secret.dat");
        fs::write(&file, b"payload").expect("write file");
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).expect("widen file mode");

        let acl = UnixDirAcl;
        assert_eq!(
            acl.harden_dir(&dir).expect("harden dir"),
            AclOutcome::Hardened
        );
        assert_eq!(
            acl.restrict_file(&file).expect("restrict file"),
            AclOutcome::Hardened
        );
        assert_eq!(
            acl.current_sddl(&dir).expect("dir sddl").as_deref(),
            Some("0700")
        );
        assert_eq!(
            acl.current_sddl(&file).expect("file sddl").as_deref(),
            Some("0600")
        );
        assert_eq!(
            acl.current_sddl(&root.join("missing"))
                .expect("missing sddl"),
            None
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_symlinks_and_mismatched_file_kinds() {
        let root = unique_temp_dir("reject");
        let dir = root.join("target-dir");
        fs::create_dir(&dir).expect("create dir");
        let file = root.join("target-file");
        fs::write(&file, b"ok").expect("write file");

        let dir_link = root.join("dir-link");
        symlink(&dir, &dir_link).expect("create dir symlink");
        let file_link = root.join("file-link");
        symlink(&file, &file_link).expect("create file symlink");

        let acl = UnixDirAcl;
        assert_eq!(
            acl.harden_dir(&dir_link)
                .expect_err("reject dir symlink")
                .code(),
            ErrorCode::RuntimeAclError
        );
        assert_eq!(
            acl.restrict_file(&file_link)
                .expect_err("reject file symlink")
                .code(),
            ErrorCode::RuntimeAclError
        );
        assert_eq!(
            acl.harden_dir(&file)
                .expect_err("reject file as dir")
                .code(),
            ErrorCode::RuntimeAclError
        );
        assert_eq!(
            acl.restrict_file(&dir)
                .expect_err("reject dir as file")
                .code(),
            ErrorCode::RuntimeAclError
        );

        let _ = fs::remove_dir_all(&root);
    }
}
