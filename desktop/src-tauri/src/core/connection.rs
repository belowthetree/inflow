//! Discovery and validation of the local core connection file.
//!
//! The desktop never generates or stores a fixed token.  Every request reads
//! `<data_dir>/runtime/core.json`, validates it against `docs/ipc-contract.md`,
//! and keeps the token only in memory.  Token values must never be logged or
//! included in errors.

use super::error::{CoreError, CoreResult};
use serde_json::Value;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

pub const PROTOCOL_VERSION: u64 = 1;
pub const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;
pub const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);
pub const IO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

const PIPE_PREFIX: &str = r"\\.\pipe\infoworld-";
const MIN_TOKEN_BYTES: usize = 32;

/// Runtime connection details resolved from `runtime/core.json`.
///
/// Deliberately does not implement `Debug`, so accidental `{:?}` logging cannot
/// reveal the token.
#[derive(Clone)]
pub struct CoreConnection {
    pub pipe_name: String,
    pub token: String,
    /// PID of the core that published this connection file.  Used to make sure
    /// a desktop-started sidecar is only ever asked to shut down when the
    /// discovery file still belongs to that child or one of its descendants
    /// (a venv console launcher runs the real interpreter as a child process).
    pub pid: u32,
}

/// Resolve the startup data directory using the same rules as the Python core.
///
/// `INFOWORLD_DATA_DIR` wins. Otherwise `<INFOWORLD_HOME>/bootstrap.json`
/// (or `~/.infoworld/bootstrap.json`) may select the directory for the next
/// process start. Missing, unreadable and malformed configuration is ignored.
/// This function never creates, migrates or switches a live data directory.
pub fn default_data_dir() -> PathBuf {
    resolve_data_dir(
        env::var_os("INFOWORLD_DATA_DIR").map(PathBuf::from),
        env::var_os("INFOWORLD_HOME").map(PathBuf::from),
        user_home_dir(),
    )
}

fn resolve_data_dir(
    data_dir_override: Option<PathBuf>,
    infoworld_home: Option<PathBuf>,
    user_home: Option<PathBuf>,
) -> PathBuf {
    let user_home = user_home.filter(|path| is_present(path));
    if let Some(path) = data_dir_override.filter(|path| is_present(path)) {
        return resolve_path(&expand_user(&path, user_home.as_deref()));
    }

    let root = match infoworld_home.filter(|path| is_present(path)) {
        Some(path) => resolve_path(&expand_user(&path, user_home.as_deref())),
        None => user_home
            .as_deref()
            .map(|home| resolve_path(&home.join(".infoworld")))
            .unwrap_or_else(|| resolve_path(Path::new(".infoworld"))),
    };

    bootstrap_data_dir(&root)
        .map(|path| {
            let path = expand_user(&path, user_home.as_deref());
            let rooted = if path.is_absolute() {
                path
            } else {
                // Python interprets a hand-authored relative locator below
                // the bootstrap root, not below the process working directory.
                root.join(path)
            };
            resolve_path(&rooted)
        })
        .unwrap_or(root)
}

fn bootstrap_data_dir(root: &Path) -> Option<PathBuf> {
    let text = fs::read_to_string(root.join("bootstrap.json")).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    if value.get("version").and_then(Value::as_u64) != Some(1) {
        return None;
    }
    value
        .get("data_dir")
        .and_then(Value::as_str)
        .filter(|path| {
            let trimmed = path.trim();
            !trimmed.is_empty() && trimmed.chars().count() <= 4096 && !trimmed.contains('\0')
        })
        .map(|path| PathBuf::from(path.trim()))
}

fn expand_user(path: &Path, user_home: Option<&Path>) -> PathBuf {
    let text = path.as_os_str().to_string_lossy();
    if text == "~" {
        return user_home
            .map(Path::to_path_buf)
            .unwrap_or_else(|| path.to_path_buf());
    }
    let suffix = text.strip_prefix("~/").or_else(|| text.strip_prefix("~\\"));
    match (suffix, user_home) {
        (Some(suffix), Some(home)) => home.join(suffix),
        _ => path.to_path_buf(),
    }
}

/// Resolve an absolute, normalised path without requiring the target to exist.
/// This mirrors the discovery semantics of Python's `Path.resolve()` while
/// still allowing a first-run data directory to be created by the core.
fn resolve_path(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        match env::current_dir() {
            Ok(directory) => directory.join(path),
            Err(_) => return path.to_path_buf(),
        }
    };

    let mut resolved = PathBuf::new();
    for component in absolute.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                let _ = resolved.pop();
            }
            _ => resolved.push(component.as_os_str()),
        }
    }
    resolved
}

fn is_present(path: &Path) -> bool {
    !path.as_os_str().to_string_lossy().trim().is_empty()
}

fn user_home_dir() -> Option<PathBuf> {
    for variable in ["USERPROFILE", "HOME"] {
        if let Some(path) = env::var_os(variable)
            .map(PathBuf::from)
            .filter(|p| is_present(p))
        {
            return Some(path);
        }
    }

    // Match Path.home()'s Windows fallback without adding a global home-dir
    // dependency just for startup path resolution.
    let drive = env::var_os("HOMEDRIVE").filter(|value| !value.is_empty());
    let path = env::var_os("HOMEPATH").filter(|value| !value.is_empty());
    match (drive, path) {
        (Some(mut drive), Some(path)) => {
            drive.push(path);
            let home = PathBuf::from(drive);
            is_present(&home).then_some(home)
        }
        _ => None,
    }
}

pub fn connection_path(data_dir: &Path) -> PathBuf {
    data_dir.join("runtime").join("core.json")
}

/// Read and validate the connection file, returning a connection ready for use.
pub fn load_connection(data_dir: &Path) -> CoreResult<CoreConnection> {
    let path = connection_path(data_dir);
    let text = fs::read_to_string(&path).map_err(|_| {
        CoreError::unavailable(
            "本地核心连接文件不存在。请先启动本地核心，或为桌面端配置可执行文件。",
        )
    })?;

    let value: Value = serde_json::from_str(&text)
        .map_err(|_| CoreError::unavailable("本地核心连接文件不是有效 JSON。"))?;
    let object = value
        .as_object()
        .ok_or_else(|| CoreError::unavailable("本地核心连接文件格式无效。"))?;

    let protocol_version = object
        .get("protocol_version")
        .and_then(Value::as_u64)
        .ok_or_else(|| CoreError::unavailable("本地核心连接文件缺少协议版本。"))?;
    if protocol_version != PROTOCOL_VERSION {
        return Err(CoreError::unavailable(format!(
            "本地核心协议版本不兼容（需要 {}）。",
            PROTOCOL_VERSION
        )));
    }

    let pipe_name = object
        .get("pipe_name")
        .and_then(Value::as_str)
        .filter(|name| is_valid_pipe_name(name))
        .ok_or_else(|| CoreError::unavailable("本地核心连接文件中的管道名无效。"))?;

    let token = object
        .get("token")
        .and_then(Value::as_str)
        .filter(|value| is_valid_token(value))
        .ok_or_else(|| CoreError::unavailable("本地核心连接文件中的令牌无效。"))?;

    let pid = object
        .get("pid")
        .and_then(Value::as_u64)
        .filter(|value| *value > 0 && *value <= u32::MAX as u64)
        .ok_or_else(|| CoreError::unavailable("本地核心连接文件中的进程号无效。"))?;

    Ok(CoreConnection {
        pipe_name: pipe_name.to_string(),
        token: token.to_string(),
        pid: pid as u32,
    })
}

fn is_valid_pipe_name(name: &str) -> bool {
    match name.strip_prefix(PIPE_PREFIX) {
        Some(fingerprint) => {
            fingerprint.len() == 16
                && fingerprint
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        }
        None => false,
    }
}

fn is_valid_token(token: &str) -> bool {
    token.len() >= MIN_TOKEN_BYTES
        && token.len() <= 256
        && token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'='))
}

#[cfg(test)]
mod tests {
    use super::resolve_data_dir;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

    fn temp_root() -> PathBuf {
        std::env::temp_dir().join(format!(
            "infoworld-rust-path-test-{}-{}",
            std::process::id(),
            TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ))
    }

    fn test_user_home() -> PathBuf {
        std::env::temp_dir().join("infoworld-rust-test-user-home")
    }

    #[test]
    fn environment_data_dir_wins_and_expands_user_home() {
        let home = test_user_home();
        let resolved = resolve_data_dir(
            Some(PathBuf::from("~/environment-data")),
            Some(PathBuf::from("ignored-home")),
            Some(home.clone()),
        );
        assert_eq!(resolved, home.join("environment-data"));
    }

    #[test]
    fn infoworld_home_changes_the_default_root() {
        let home = test_user_home();
        let resolved = resolve_data_dir(
            None,
            Some(PathBuf::from("~/.portable-infoworld")),
            Some(home.clone()),
        );
        assert_eq!(resolved, home.join(".portable-infoworld"));
    }

    #[test]
    fn default_root_is_dot_infoworld_under_user_home() {
        let home = test_user_home();
        assert_eq!(
            resolve_data_dir(None, None, Some(home.clone())),
            home.join(".infoworld")
        );
        assert_eq!(
            resolve_data_dir(None, None, None),
            std::env::current_dir()
                .expect("current directory")
                .join(".infoworld")
        );
    }

    #[test]
    fn blank_environment_values_fall_back_safely() {
        let home = test_user_home();
        let resolved = resolve_data_dir(
            Some(PathBuf::from("   ")),
            Some(PathBuf::from(" ")),
            Some(home.clone()),
        );
        assert_eq!(resolved, home.join(".infoworld"));
    }

    #[test]
    fn relative_paths_are_absolute_and_normalised_after_expansion() {
        let current = std::env::current_dir().expect("current directory");
        let relative_data = PathBuf::from("temporary")
            .join("..")
            .join("environment-data");
        assert_eq!(
            resolve_data_dir(Some(relative_data), None, None),
            current.join("environment-data")
        );

        let root_name = format!("infoworld-relative-root-{}", std::process::id());
        let relative_root = PathBuf::from(&root_name).join("..").join(&root_name);
        assert_eq!(
            resolve_data_dir(None, Some(relative_root), None),
            current.join(root_name)
        );
    }

    #[test]
    fn valid_version_one_bootstrap_selects_next_startup_directory() {
        let root = temp_root();
        fs::create_dir_all(&root).expect("create test root");
        fs::write(
            root.join("bootstrap.json"),
            r#"{"version":1,"data_dir":"~/next-data"}"#,
        )
        .expect("write bootstrap");
        // Path.home() is absolute in production. Keeping this injected home
        // absolute also matches Python's expanduser-then-root-join behaviour.
        let home = std::env::temp_dir().join("infoworld-test-user-home");

        let resolved = resolve_data_dir(None, Some(root.clone()), Some(home.clone()));
        assert_eq!(resolved, home.join("next-data"));

        let overridden = resolve_data_dir(
            Some(PathBuf::from("explicit-environment-data")),
            Some(root.clone()),
            Some(home),
        );
        assert_eq!(
            overridden,
            std::env::current_dir()
                .expect("current directory")
                .join("explicit-environment-data")
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn relative_bootstrap_data_dir_is_relative_to_its_root() {
        let root = temp_root();
        fs::create_dir_all(&root).expect("create test root");
        fs::write(
            root.join("bootstrap.json"),
            r#"{"version":1,"data_dir":"  portable/data  "}"#,
        )
        .expect("write bootstrap");

        let resolved = resolve_data_dir(
            None,
            Some(root.clone()),
            Some(PathBuf::from("ignored-user-home")),
        );
        assert_eq!(resolved, root.join("portable/data"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn corrupt_or_incompatible_bootstrap_is_ignored() {
        let root = temp_root();
        fs::create_dir_all(&root).expect("create test root");
        let invalid_payloads = [
            "not JSON",
            r#"[]"#,
            r#"{"version":2,"data_dir":"other"}"#,
            r#"{"version":1}"#,
            r#"{"version":1,"data_dir":null}"#,
            r#"{"version":1,"data_dir":false}"#,
            r#"{"version":1,"data_dir":"   "}"#,
        ];

        for payload in invalid_payloads {
            fs::write(root.join("bootstrap.json"), payload).expect("write invalid bootstrap");
            assert_eq!(
                resolve_data_dir(None, Some(root.clone()), Some(PathBuf::from("user-home"))),
                root
            );
        }
        let _ = fs::remove_dir_all(root);
    }
}
