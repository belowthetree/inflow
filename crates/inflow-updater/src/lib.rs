//! Pure-Rust GitHub auto-updater engine for InfoWorld / inflow desktop.

pub mod changelog;
pub mod client;
pub mod crypto;
pub mod error;
pub mod launcher;
pub mod macos_bundle;
pub mod manifest;
pub mod portable;
pub mod semver;

pub const DEFAULT_REPO: &str = "belowthetree/inflow";
pub const PLATFORM_WINDOWS_X64: &str = "windows-x86_64";
pub const PLATFORM_MACOS_ARM64: &str = "macos-aarch64";

/// Return the update manifest platform key for the current compile target.
pub const fn current_platform_key() -> &'static str {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        PLATFORM_MACOS_ARM64
    }
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    {
        PLATFORM_WINDOWS_X64
    }
}

#[cfg(test)]
pub(crate) fn test_tempdir() -> tempfile::TempDir {
    let root = std::env::var_os("CARGO_TARGET_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("..")
                .join("target")
        })
        .join("test-tmp");
    std::fs::create_dir_all(&root).expect("create test-tmp under target");
    tempfile::tempdir_in(&root).expect("create tempdir under target/test-tmp")
}
