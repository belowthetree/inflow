use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::error::{Result, UpdaterError};

/// Required paths relative to `inflow.app` inside a macOS update `.app.tar.gz` archive.
pub const REQUIRED_APP_BUNDLE_FILES: &[&str] = &[
    "Contents/Info.plist",
    "Contents/MacOS/inflow-desktop",
    "Contents/MacOS/inflow",
    "Contents/Resources/libpdfium.dylib",
];

/// Validate a single tar entry path from `tar -tzf` before extracting.
///
/// Rejects path traversal (`..`), backslashes, leading `/`, control characters,
/// `.` segments after leading `./` normalization, and anything outside `inflow.app`.
pub fn validate_tar_entry_path(raw: &str) -> Result<()> {
    if raw.is_empty() || raw.chars().any(char::is_control) {
        return Err(UpdaterError::MacosBundleInvalid(format!(
            "归档包含非法路径条目：{raw:?}"
        )));
    }
    if raw.starts_with('/') || raw.contains('\\') {
        return Err(UpdaterError::MacosBundleInvalid(format!(
            "归档包含不安全路径条目：{raw}"
        )));
    }

    let mut normalized = raw.trim_end_matches('/');
    while let Some(rest) = normalized.strip_prefix("./") {
        normalized = rest;
    }

    if normalized.is_empty() {
        return Err(UpdaterError::MacosBundleInvalid(format!(
            "归档包含不允许的根目录条目：{raw}"
        )));
    }

    if normalized
        .split('/')
        .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(UpdaterError::MacosBundleInvalid(format!(
            "归档包含路径穿越或空段：{raw}"
        )));
    }

    if normalized != "inflow.app" && !normalized.starts_with("inflow.app/") {
        return Err(UpdaterError::MacosBundleInvalid(format!(
            "归档条目位于 inflow.app 之外：{raw}"
        )));
    }

    Ok(())
}

/// Recursively verify that `bundle_root` is a real directory and contains no symlinks escaping it.
pub fn verify_no_symlinks_escaping_root(bundle_root: &Path) -> Result<()> {
    let root_meta = fs::symlink_metadata(bundle_root).map_err(|e| {
        UpdaterError::MacosBundleInvalid(format!(
            "无法读取应用包根目录 {}：{e}",
            bundle_root.display()
        ))
    })?;
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Err(UpdaterError::MacosBundleInvalid(format!(
            "应用包根目录无效或为符号链接：{}",
            bundle_root.display()
        )));
    }

    let canonical_root = fs::canonicalize(bundle_root).map_err(|e| {
        UpdaterError::MacosBundleInvalid(format!(
            "无法解析应用包规范路径 {}：{e}",
            bundle_root.display()
        ))
    })?;

    let mut stack = vec![bundle_root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = fs::read_dir(&dir)?;
        for entry in entries {
            let entry = entry?;
            let path = entry.path();
            let meta = fs::symlink_metadata(&path)?;
            if meta.file_type().is_symlink() {
                validate_bundle_symlink(&path, &canonical_root, bundle_root)?;
            } else if meta.is_dir() {
                stack.push(path);
            }
        }
    }

    Ok(())
}

fn validate_bundle_symlink(
    link_path: &Path,
    canonical_root: &Path,
    bundle_root: &Path,
) -> Result<()> {
    let target = fs::read_link(link_path)?;
    if target.is_absolute() {
        return Err(UpdaterError::MacosBundleInvalid(format!(
            "应用包包含绝对路径符号链接：{} -> {}",
            link_path.display(),
            target.display()
        )));
    }

    let rel_parent = link_path
        .parent()
        .and_then(|p| p.strip_prefix(bundle_root).ok())
        .ok_or_else(|| {
            UpdaterError::MacosBundleInvalid(format!(
                "符号链接位于应用包之外：{}",
                link_path.display()
            ))
        })?;

    let mut depth: usize = rel_parent.components().count();
    for comp in target.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if depth == 0 {
                    return Err(UpdaterError::MacosBundleInvalid(format!(
                        "符号链接相对路径越界：{} -> {}",
                        link_path.display(),
                        target.display()
                    )));
                }
                depth -= 1;
            }
            Component::Normal(_) => {
                depth += 1;
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(UpdaterError::MacosBundleInvalid(format!(
                    "符号链接包含非法根路径：{} -> {}",
                    link_path.display(),
                    target.display()
                )));
            }
        }
    }

    let joined = link_path
        .parent()
        .map(|p| p.join(&target))
        .unwrap_or_else(|| target.clone());
    let resolved = fs::canonicalize(&joined).map_err(|e| {
        UpdaterError::MacosBundleInvalid(format!(
            "符号链接目标无效或已损坏：{} -> {}（{e}）",
            link_path.display(),
            target.display()
        ))
    })?;
    if !resolved.starts_with(canonical_root) {
        return Err(UpdaterError::MacosBundleInvalid(format!(
            "符号链接目标越出应用包边界：{} -> {}",
            link_path.display(),
            resolved.display()
        )));
    }

    Ok(())
}

/// Extract a downloaded `.app.tar.gz` update into `staging_root`, validate every tar entry,
/// check required runtime bundle files and Unix executable bits, and return the staged `inflow.app` path.
pub fn stage_macos_app_archive(archive_path: &Path, staging_root: &Path) -> Result<PathBuf> {
    #[cfg(not(unix))]
    {
        let _ = (archive_path, staging_root);
        Err(UpdaterError::UnsupportedInstallKind(
            "当前操作系统不支持解包 macOS 应用归档。".to_owned(),
        ))
    }

    #[cfg(unix)]
    {
        stage_macos_app_archive_unix(archive_path, staging_root)
    }
}

#[cfg(unix)]
fn tar_program() -> &'static str {
    if cfg!(target_os = "macos") {
        "/usr/bin/tar"
    } else {
        "tar"
    }
}

#[cfg(unix)]
fn stage_macos_app_archive_unix(archive_path: &Path, staging_root: &Path) -> Result<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    if !archive_path.is_file() {
        return Err(UpdaterError::MacosBundleInvalid(format!(
            "更新归档不存在：{}",
            archive_path.display()
        )));
    }

    let tar = tar_program();
    let list_output = Command::new(tar)
        .args(["-tzf"])
        .arg(archive_path)
        .output()
        .map_err(|e| UpdaterError::MacosBundleInvalid(format!("无法启动 tar 检查归档：{e}")))?;

    if !list_output.status.success() {
        return Err(UpdaterError::MacosBundleInvalid(format!(
            "归档列表读取失败：{}",
            String::from_utf8_lossy(&list_output.stderr).trim()
        )));
    }

    let listing = String::from_utf8(list_output.stdout)
        .map_err(|_| UpdaterError::MacosBundleInvalid("归档包含非 UTF-8 路径条目".to_owned()))?;
    let mut entry_count = 0usize;
    for line in listing.lines().filter(|l| !l.is_empty()) {
        validate_tar_entry_path(line)?;
        entry_count += 1;
    }
    if entry_count == 0 {
        return Err(UpdaterError::MacosBundleInvalid(
            "更新归档为空，未包含 inflow.app。".to_owned(),
        ));
    }

    if staging_root.exists() {
        fs::remove_dir_all(staging_root)?;
    }
    fs::create_dir_all(staging_root)?;

    let extract_res = (|| -> Result<PathBuf> {
        let extract_output = Command::new(tar)
            .args(["-xzf"])
            .arg(archive_path)
            .arg("-C")
            .arg(staging_root)
            .output()
            .map_err(|e| UpdaterError::MacosBundleInvalid(format!("无法启动 tar 解压归档：{e}")))?;

        if !extract_output.status.success() {
            return Err(UpdaterError::MacosBundleInvalid(format!(
                "应用归档解压失败：{}",
                String::from_utf8_lossy(&extract_output.stderr).trim()
            )));
        }

        let app_root = staging_root.join("inflow.app");
        verify_no_symlinks_escaping_root(&app_root)?;

        for rel in REQUIRED_APP_BUNDLE_FILES {
            let candidate = app_root.join(rel);
            let meta = fs::symlink_metadata(&candidate).map_err(|_| {
                UpdaterError::MacosBundleInvalid(format!("应用包缺少必需文件：{rel}"))
            })?;
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(UpdaterError::MacosBundleInvalid(format!(
                    "应用包必需文件无效或为符号链接：{rel}"
                )));
            }
        }

        for rel in ["Contents/MacOS/inflow-desktop", "Contents/MacOS/inflow"] {
            let meta = fs::symlink_metadata(app_root.join(rel))?;
            if (meta.permissions().mode() & 0o111) == 0 {
                return Err(UpdaterError::MacosBundleInvalid(format!(
                    "应用包二进制缺少可执行权限：{rel}"
                )));
            }
        }

        let whisper_path = app_root.join("Contents/MacOS/whisper-cli");
        if let Ok(meta) = fs::symlink_metadata(&whisper_path) {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(UpdaterError::MacosBundleInvalid(
                    "whisper-cli 条目无效或为符号链接".to_owned(),
                ));
            }
            if (meta.permissions().mode() & 0o111) == 0 {
                return Err(UpdaterError::MacosBundleInvalid(
                    "应用包 whisper-cli 缺少可执行权限".to_owned(),
                ));
            }
        }

        Ok(app_root)
    })();

    if extract_res.is_err() {
        let _ = fs::remove_dir_all(staging_root);
    }
    extract_res
}

#[cfg(test)]
mod tests {
    use super::{
        validate_tar_entry_path, verify_no_symlinks_escaping_root, REQUIRED_APP_BUNDLE_FILES,
    };
    use crate::test_tempdir;
    use std::fs;

    #[test]
    fn validates_and_rejects_tar_entry_paths() {
        assert!(validate_tar_entry_path("inflow.app/").is_ok());
        assert!(validate_tar_entry_path("./inflow.app/Contents/Info.plist").is_ok());
        assert!(validate_tar_entry_path("inflow.app/Contents/MacOS/inflow-desktop").is_ok());

        assert!(validate_tar_entry_path("").is_err());
        assert!(validate_tar_entry_path(".").is_err());
        assert!(validate_tar_entry_path("./").is_err());
        assert!(validate_tar_entry_path("/Applications/inflow.app").is_err());
        assert!(validate_tar_entry_path("inflow.app/../evil").is_err());
        assert!(validate_tar_entry_path("inflow.app\\Contents\\Info.plist").is_err());
        assert!(validate_tar_entry_path("other.app/Contents/Info.plist").is_err());
        assert!(validate_tar_entry_path("._inflow.app").is_err());
    }

    #[test]
    fn verifies_clean_bundle_tree_without_symlinks() {
        let tmp = test_tempdir();
        let bundle = tmp.path().join("inflow.app");
        for rel in REQUIRED_APP_BUNDLE_FILES {
            let p = bundle.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, b"ok").unwrap();
        }
        assert!(verify_no_symlinks_escaping_root(&bundle).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn stages_valid_tar_gz_and_rejects_missing_or_escaping_bundles() {
        use super::stage_macos_app_archive;
        use std::os::unix::fs::{symlink, PermissionsExt};
        use std::process::Command;

        let tmp = test_tempdir();
        let src_parent = tmp.path().join("src");
        let app_dir = src_parent.join("inflow.app");
        for rel in REQUIRED_APP_BUNDLE_FILES {
            let p = app_dir.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, b"payload").unwrap();
            if rel.contains("Contents/MacOS/") {
                let mut perms = fs::metadata(&p).unwrap().permissions();
                perms.set_mode(0o755);
                fs::set_permissions(&p, perms).unwrap();
            }
        }

        let valid_tgz = tmp.path().join("valid.app.tar.gz");
        let status = Command::new(super::tar_program())
            .env("COPYFILE_DISABLE", "1")
            .args(["-czf"])
            .arg(&valid_tgz)
            .arg("-C")
            .arg(&src_parent)
            .arg("inflow.app")
            .status()
            .unwrap();
        assert!(status.success());

        let staging_ok = tmp.path().join("staging-ok");
        let staged_app = stage_macos_app_archive(&valid_tgz, &staging_ok).unwrap();
        assert_eq!(staged_app, staging_ok.join("inflow.app"));
        assert!(staged_app.join("Contents/Info.plist").is_file());

        // Escaping symlink must fail and clean up staging directory.
        let outside = tmp.path().join("outside-secret.txt");
        fs::write(&outside, b"secret").unwrap();
        let symlink_path = app_dir.join("Contents/Resources/escape");
        symlink("../../../outside-secret.txt", &symlink_path).unwrap();

        let escape_tgz = tmp.path().join("escape.app.tar.gz");
        let status = Command::new(super::tar_program())
            .env("COPYFILE_DISABLE", "1")
            .args(["-czf"])
            .arg(&escape_tgz)
            .arg("-C")
            .arg(&src_parent)
            .arg("inflow.app")
            .status()
            .unwrap();
        assert!(status.success());

        let staging_bad = tmp.path().join("staging-bad");
        assert!(stage_macos_app_archive(&escape_tgz, &staging_bad).is_err());
        assert!(!staging_bad.exists());
        fs::remove_file(&symlink_path).unwrap();

        // Missing required file must also fail.
        fs::remove_file(app_dir.join("Contents/Resources/libpdfium.dylib")).unwrap();
        let incomplete_tgz = tmp.path().join("incomplete.app.tar.gz");
        let status = Command::new(super::tar_program())
            .env("COPYFILE_DISABLE", "1")
            .args(["-czf"])
            .arg(&incomplete_tgz)
            .arg("-C")
            .arg(&src_parent)
            .arg("inflow.app")
            .status()
            .unwrap();
        assert!(status.success());

        let staging_incomplete = tmp.path().join("staging-incomplete");
        assert!(stage_macos_app_archive(&incomplete_tgz, &staging_incomplete).is_err());
        assert!(!staging_incomplete.exists());
    }
}
