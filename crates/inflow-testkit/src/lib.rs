//! # inflow-testkit
//!
//! Test-only helpers shared by the inflow crates: a temporary data directory
//! (so tests never touch `%USERPROFILE%\.infoworld`) and a process-wide
//! environment-variable guard that serialises `set`/`remove` across threads.
//!
//! This crate deliberately does **not** depend on `inflow-domain`: `inflow-storage`
//! will dev-depend on `inflow-testkit`, and the reverse edge would form a cycle.
//!
//! ## Where temporary directories live
//!
//! [`TempDataDir`] picks the first *writable* root from this list, so tests keep
//! working under locked-down CI/sandboxed shells where the OS temp directory is
//! not writable by the test process:
//!
//! 1. `INFOWORLD_TEST_TEMP` (explicit override, e.g. a fast local disk);
//! 2. `CARGO_TARGET_TMPDIR` (cargo's per-target scratch dir, when present);
//! 3. `std::env::temp_dir()` (the normal case);
//! 4. `<workspace>/target/testkit-tmp` (build-tree fallback).

pub mod corpus;

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use tempfile::TempDir;

/// Prefix of every generated directory, so leftovers are easy to identify.
const DIR_PREFIX: &str = "infoworld-test-";

/// Candidates for the temporary root, in priority order. The first one in
/// which a directory can actually be created wins.
fn candidate_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(explicit) = std::env::var_os("INFOWORLD_TEST_TEMP") {
        roots.push(PathBuf::from(explicit));
    }
    if let Some(cargo_tmp) = std::env::var_os("CARGO_TARGET_TMPDIR") {
        roots.push(PathBuf::from(cargo_tmp));
    }
    roots.push(std::env::temp_dir());
    // `CARGO_MANIFEST_DIR` is `<repo>/crates/inflow-testkit` at build time, so the
    // workspace `target/` directory is two levels up.
    if let Some(repo_root) = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2) {
        roots.push(repo_root.join("target").join("testkit-tmp"));
    }
    roots
}

/// A throw-away data directory that mirrors the shape of a real data dir.
///
/// The tree lives under a writable temporary root (see the crate docs) and is
/// removed recursively when the guard is dropped. Use
/// [`TempDataDir::into_path`] when a test needs the directory to outlive the
/// guard (for example to reopen a database after a simulated restart).
#[derive(Debug)]
pub struct TempDataDir {
    dir: Option<TempDir>,
}

impl TempDataDir {
    /// Create a new temporary data directory.
    ///
    /// # Panics
    ///
    /// Panics when no temporary root is writable; tests are allowed to fail
    /// loudly at that point.
    #[must_use]
    pub fn new() -> Self {
        Self::try_new().expect("create a temporary data directory")
    }

    /// Create a new temporary data directory, propagating I/O errors.
    pub fn try_new() -> io::Result<Self> {
        let mut last_error: Option<io::Error> = None;
        for root in candidate_roots() {
            if std::fs::create_dir_all(&root).is_err() && !root.is_dir() {
                continue;
            }
            match tempfile::Builder::new()
                .prefix(DIR_PREFIX)
                .tempdir_in(&root)
            {
                Ok(dir) => return Ok(Self { dir: Some(dir) }),
                Err(error) => last_error = Some(error),
            }
        }
        Err(last_error.unwrap_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "no writable temporary root (set INFOWORLD_TEST_TEMP)",
            )
        }))
    }

    /// The directory path.
    ///
    /// # Panics
    ///
    /// Panics if the directory was already released with
    /// [`TempDataDir::into_path`] — that method consumes `self`, so this can
    /// only happen through an explicit `Option` dance in the caller.
    #[must_use]
    pub fn path(&self) -> &Path {
        self.dir
            .as_ref()
            .expect("temporary data directory still exists")
            .path()
    }

    /// Resolve a path inside the data directory.
    #[must_use]
    pub fn join(&self, relative: impl AsRef<Path>) -> PathBuf {
        self.path().join(relative)
    }

    /// Release ownership of the directory so it survives the guard.
    ///
    /// The caller becomes responsible for deleting it.
    #[must_use]
    pub fn into_path(mut self) -> PathBuf {
        self.dir
            .take()
            .expect("temporary data directory still exists")
            .keep()
    }
}

impl Default for TempDataDir {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for TempDataDir {
    /// Removing the directory tree is `TempDir`'s job; taking the `Option`
    /// (and dropping the value) makes the cleanup explicit here.
    fn drop(&mut self) {
        drop(self.dir.take());
    }
}

/// Run `body` with a fresh temporary data directory, removing it afterwards.
///
/// The directory is gone by the time this function returns, even if `body`
/// panics (unwinding still drops the guard).
pub fn with_temp_dir<T>(body: impl FnOnce(&Path) -> T) -> T {
    let dir = TempDataDir::new();
    let outcome = body(dir.path());
    drop(dir);
    outcome
}

/// Serialises every in-process environment mutation made through this crate.
///
/// `std::env` is process-global, so tests that flip variables must not overlap.
/// Holding this lock for the lifetime of an [`EnvVarGuard`] makes that
/// automatic.
static ENV_MUTEX: Mutex<()> = Mutex::new(());

/// Sets or removes one environment variable and restores it on drop.
///
/// The guard holds a process-wide lock for its whole lifetime, so guards are
/// implicitly serialised; unrelated test threads no longer see the variable
/// change underneath them until the guard is released.
#[derive(Debug)]
pub struct EnvVarGuard {
    key: String,
    previous: Option<OsString>,
    // Declared last so the lock is released after the variable is restored.
    _lock: MutexGuard<'static, ()>,
}

impl EnvVarGuard {
    /// Set `key` to `value` until the guard is dropped.
    #[must_use]
    pub fn set(key: impl Into<String>, value: impl AsRef<OsStr>) -> Self {
        let key = key.into();
        let previous = std::env::var_os(&key);
        let lock = lock_env();
        std::env::set_var(&key, value);
        Self {
            key,
            previous,
            _lock: lock,
        }
    }

    /// Remove `key` until the guard is dropped.
    #[must_use]
    pub fn remove(key: impl Into<String>) -> Self {
        let key = key.into();
        let previous = std::env::var_os(&key);
        let lock = lock_env();
        std::env::remove_var(&key);
        Self {
            key,
            previous,
            _lock: lock,
        }
    }

    /// The variable this guard owns.
    #[must_use]
    pub fn key(&self) -> &str {
        &self.key
    }
}

impl Drop for EnvVarGuard {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(previous) => std::env::set_var(&self.key, previous),
            None => std::env::remove_var(&self.key),
        }
    }
}

fn lock_env() -> MutexGuard<'static, ()> {
    // A panicking test must not poison the lock for every other test.
    ENV_MUTEX
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn temp_data_dir_is_created_and_cleaned_up() {
        let path = {
            let dir = TempDataDir::new();
            assert!(dir.path().is_dir());
            assert!(dir.path().to_string_lossy().contains("infoworld-test-"));
            let nested = dir.join("objects/aa");
            std::fs::create_dir_all(&nested).expect("create nested dir");
            assert!(nested.is_dir());
            dir.path().to_path_buf()
        };
        assert!(!path.exists(), "data directory must be removed on drop");
    }

    #[test]
    fn temp_data_dir_is_writable() {
        let dir = TempDataDir::new();
        let probe = dir.join("probe.bin");
        std::fs::write(&probe, b"ok").expect("write inside the data directory");
        assert_eq!(std::fs::read(&probe).expect("read back"), b"ok");
    }

    #[test]
    fn candidate_roots_are_absolute_and_end_with_the_build_tree_fallback() {
        let roots = candidate_roots();
        assert!(!roots.is_empty());
        assert!(
            roots.iter().all(|root| root.is_absolute()),
            "roots must be absolute: {roots:?}"
        );
        assert_eq!(
            roots.last(),
            Some(
                &Path::new(env!("CARGO_MANIFEST_DIR"))
                    .ancestors()
                    .nth(2)
                    .expect("workspace root")
                    .join("target")
                    .join("testkit-tmp")
            )
        );
    }

    #[test]
    fn into_path_keeps_the_directory_until_the_caller_removes_it() {
        let dir = TempDataDir::new();
        let path = dir.into_path();
        assert!(path.is_dir());
        std::fs::write(path.join("marker"), b"x").expect("write marker");
        assert!(path.join("marker").exists());
        std::fs::remove_dir_all(&path).expect("cleanup");
    }

    #[test]
    fn with_temp_dir_passes_a_live_directory_and_returns_the_value() {
        let mut seen: Option<PathBuf> = None;
        let value = with_temp_dir(|path| {
            assert!(path.is_dir());
            seen = Some(path.to_path_buf());
            std::fs::write(path.join("payload.txt"), b"hello").expect("write");
            41 + 1
        });
        assert_eq!(value, 42);
        let seen = seen.expect("path captured");
        assert!(!seen.exists(), "directory must be removed afterwards");
    }

    #[test]
    fn env_var_guard_restores_a_missing_variable() {
        const KEY: &str = "INFOWORLD_TESTKIT_ENV_ABSENT";
        std::env::remove_var(KEY);
        {
            let guard = EnvVarGuard::set(KEY, "temporary");
            assert_eq!(guard.key(), KEY);
            assert_eq!(std::env::var(KEY).as_deref(), Ok("temporary"));
        }
        assert!(std::env::var_os(KEY).is_none());
    }

    #[test]
    fn env_var_guard_restores_a_previous_value() {
        const KEY: &str = "INFOWORLD_TESTKIT_ENV_EXISTING";
        std::env::set_var(KEY, "original");
        {
            let _guard = EnvVarGuard::set(KEY, "temporary");
            assert_eq!(std::env::var(KEY).as_deref(), Ok("temporary"));
        }
        assert_eq!(std::env::var(KEY).as_deref(), Ok("original"));
        std::env::remove_var(KEY);
    }

    #[test]
    fn env_var_guards_are_serialised_across_threads() {
        const KEY: &str = "INFOWORLD_TESTKIT_ENV_SHARED";
        static INSIDE: AtomicUsize = AtomicUsize::new(0);
        let overlaps = Arc::new(AtomicUsize::new(0));

        let mut handles = Vec::new();
        for _ in 0..4 {
            let overlaps = Arc::clone(&overlaps);
            handles.push(thread::spawn(move || {
                let _guard = EnvVarGuard::set(KEY, "held");
                if INSIDE.fetch_add(1, Ordering::SeqCst) != 0 {
                    overlaps.fetch_add(1, Ordering::SeqCst);
                }
                thread::sleep(Duration::from_millis(10));
                INSIDE.fetch_sub(1, Ordering::SeqCst);
            }));
        }
        for handle in handles {
            handle.join().expect("thread");
        }
        assert_eq!(overlaps.load(Ordering::SeqCst), 0, "guards overlapped");
        std::env::remove_var(KEY);
    }
}
