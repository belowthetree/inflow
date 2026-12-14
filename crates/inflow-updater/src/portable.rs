use std::fs;
use std::io;
use std::path::Path;

use zip::ZipArchive;

use crate::error::{Result, UpdaterError};

/// Core files required inside every Windows x64 portable package.
pub const REQUIRED_PORTABLE_FILES: [&str; 5] = [
    "inflow-desktop.exe",
    "inflow.exe",
    "whisper-cli.exe",
    "pdfium.dll",
    "DirectML.dll",
];

/// Extract `zip_path` into a clean `staging_dir`, preventing Zip-Slip and checking
/// that all 5 core runtime files are present and non-empty.
pub fn stage_portable_zip(zip_path: &Path, staging_dir: &Path) -> Result<()> {
    if !zip_path.is_file() {
        return Err(UpdaterError::PortableArchiveInvalid(format!(
            "便携包文件不存在：{}",
            zip_path.display()
        )));
    }

    if staging_dir.exists() {
        fs::remove_dir_all(staging_dir)?;
    }
    fs::create_dir_all(staging_dir)?;

    let file = fs::File::open(zip_path)?;
    let mut archive = ZipArchive::new(file).map_err(|e| {
        UpdaterError::PortableArchiveInvalid(format!("无法读取便携包 ZIP：{e}"))
    })?;

    for idx in 0..archive.len() {
        let mut entry = archive.by_index(idx).map_err(|e| {
            UpdaterError::PortableArchiveInvalid(format!("读取压缩条目失败：{e}"))
        })?;
        let Some(enclosed) = entry.enclosed_name() else {
            let raw_name = String::from_utf8_lossy(entry.name_raw());
            return Err(UpdaterError::PortableArchiveInvalid(format!(
                "检测到非法压缩路径（Zip-Slip）：{raw_name}",
            )));
        };
        if enclosed.as_os_str().is_empty() {
            continue;
        }
        let target = staging_dir.join(enclosed);
        if entry.is_dir() {
            fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out = fs::File::create(&target)?;
        io::copy(&mut entry, &mut out)?;
    }

    for required in REQUIRED_PORTABLE_FILES {
        let path = staging_dir.join(required);
        let meta = fs::metadata(&path).map_err(|_| {
            UpdaterError::PortableArchiveInvalid(format!(
                "便携包缺少必需运行时文件：{required}"
            ))
        })?;
        if !meta.is_file() || meta.len() == 0 {
            return Err(UpdaterError::PortableArchiveInvalid(format!(
                "便携包内文件无效或为空：{required}"
            )));
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Write;
    use std::path::Path;

    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    use super::{stage_portable_zip, REQUIRED_PORTABLE_FILES};
    use crate::test_tempdir;

    fn write_test_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let file = fs::File::create(path).unwrap();
        let mut zip = ZipWriter::new(file);
        let options = SimpleFileOptions::default();
        for (name, bytes) in entries {
            zip.start_file(*name, options).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn stages_valid_portable_zip_and_rejects_incomplete_or_zipslip() {
        let tmp = test_tempdir();
        let good_zip = tmp.path().join("good.zip");
        let staging = tmp.path().join("staging");

        let mut entries: Vec<(&str, &[u8])> = REQUIRED_PORTABLE_FILES
            .iter()
            .map(|name| (*name, b"binary-content".as_slice()))
            .collect();
        entries.push(("README.txt", b"readme"));
        entries.push((".portable", b"inflow-portable\n"));
        write_test_zip(&good_zip, &entries);

        stage_portable_zip(&good_zip, &staging).unwrap();
        for req in REQUIRED_PORTABLE_FILES {
            assert!(staging.join(req).is_file());
        }
        assert!(staging.join(".portable").is_file());

        // Missing DirectML.dll must fail.
        let incomplete_zip = tmp.path().join("incomplete.zip");
        write_test_zip(
            &incomplete_zip,
            &[
                ("inflow-desktop.exe", b"1"),
                ("inflow.exe", b"1"),
                ("whisper-cli.exe", b"1"),
                ("pdfium.dll", b"1"),
            ],
        );
        assert!(stage_portable_zip(&incomplete_zip, &staging).is_err());

        // Zip-Slip path traversal must fail.
        let bad_zip = tmp.path().join("zipslip.zip");
        write_test_zip(&bad_zip, &[("../escaped.txt", b"evil")]);
        assert!(stage_portable_zip(&bad_zip, &staging).is_err());
    }
}
