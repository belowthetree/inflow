//! Controlled local-core process lifecycle.
//!
//! Discovery order:
//! 1. an already running core advertised by `<data_dir>/runtime/core.json`;
//! 2. otherwise, a fixed sidecar executable launched as
//!    `core serve --data-dir <DIR>`.
//!
//! The desktop only ever terminates a child process it started itself.  An
//! already-running core is never stopped on desktop exit.  No shell string is
//! executed: the executable path and arguments are passed directly to
//! `Command`.

use super::client;
use super::connection::{self, CoreConnection};
use super::error::{CoreError, CoreResult};
use std::env;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const CORE_START_TIMEOUT: Duration = Duration::from_secs(12);
const CORE_START_POLL: Duration = Duration::from_millis(100);
/// How long a core started by this process gets to exit after `core.shutdown`
/// before it is terminated.
const CORE_STOP_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone)]
pub struct CoreManager {
    data_dir: PathBuf,
    sidecar_candidates: Vec<PathBuf>,
    startup: Arc<Mutex<()>>,
    runtime: Arc<Mutex<RuntimeState>>,
}

struct RuntimeState {
    /// Set only after this desktop process successfully spawned the core.
    owned_child: Option<Child>,
}

impl CoreManager {
    pub fn new(data_dir: PathBuf, sidecar_candidates: Vec<PathBuf>) -> Self {
        Self {
            data_dir,
            sidecar_candidates,
            startup: Arc::new(Mutex::new(())),
            runtime: Arc::new(Mutex::new(RuntimeState { owned_child: None })),
        }
    }

    /// Run `operation` against a reachable core, connecting or starting it first.
    pub fn with_core<T>(
        &self,
        operation: impl FnOnce(&CoreConnection) -> CoreResult<T>,
    ) -> CoreResult<T> {
        let connection = self.ensure_connection()?;
        operation(&connection)
    }

    fn ensure_connection(&self) -> CoreResult<CoreConnection> {
        let _startup_guard = self
            .startup
            .lock()
            .map_err(|_| CoreError::core_error("本地核心启动状态不可用。"))?;

        let connection_file = connection::connection_path(&self.data_dir);
        let mut existing_error: Option<CoreError> = None;
        if connection_file.is_file() {
            let connection = connection::load_connection(&self.data_dir)?;
            match client::ping(&connection) {
                Ok(()) => return Ok(connection),
                Err(error) => existing_error = Some(error),
            }
            // A reachable core is preferred.  If the file is valid but the pipe
            // is stale or briefly saturated, try to start a controlled sidecar.
        }

        let executable = match self.resolve_executable() {
            Ok(executable) => executable,
            Err(error) => {
                // Keep the more specific pipe error when a connection file
                // exists; this avoids claiming the core is not installed when
                // it is merely unreachable.
                return Err(existing_error.unwrap_or(error));
            }
        };
        // Clear a previously exited child before spawning again; otherwise the
        // stale handle would make `spawn_core` kill the replacement process.
        self.take_exited_child()?;
        self.spawn_core(&executable)?;
        self.wait_for_core()
    }

    fn resolve_executable(&self) -> CoreResult<PathBuf> {
        if let Some(value) = env::var_os("INFOWORLD_CORE_EXECUTABLE") {
            let path = PathBuf::from(value);
            if path.is_file() {
                return Ok(path);
            }
            return Err(CoreError::unavailable(
                "INFOWORLD_CORE_EXECUTABLE 指定的本地核心可执行文件不存在。",
            ));
        }

        for candidate in &self.sidecar_candidates {
            if candidate.is_file() {
                return Ok(candidate.clone());
            }
        }

        Err(CoreError::unavailable(
            "未找到可用的本地核心。请先运行 `infoworld core serve --data-dir <DIR>`，或为开发环境设置 INFOWORLD_CORE_EXECUTABLE。",
        ))
    }

    fn spawn_core(&self, executable: &Path) -> CoreResult<()> {
        let mut command = Command::new(executable);
        command
            .arg("core")
            .arg("serve")
            .arg("--data-dir")
            .arg(&self.data_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = command.spawn().map_err(|_| {
            CoreError::unavailable("无法启动本地核心进程，请检查可执行文件和权限。")
        })?;

        let mut runtime = self
            .runtime
            .lock()
            .map_err(|_| CoreError::core_error("本地核心进程状态不可用。"))?;
        if runtime.owned_child.is_some() {
            // Another command already started the controlled core in this
            // process; do not keep a duplicate child.
            let _ = child.kill();
            let _ = child.wait();
            return Ok(());
        }
        runtime.owned_child = Some(child);
        Ok(())
    }

    fn wait_for_core(&self) -> CoreResult<CoreConnection> {
        let deadline = Instant::now() + CORE_START_TIMEOUT;
        let mut last_error: Option<CoreError>;

        loop {
            match connection::load_connection(&self.data_dir)
                .and_then(|connection| client::ping(&connection).map(|_| connection))
            {
                Ok(connection) => return Ok(connection),
                Err(error) => last_error = Some(error),
            }

            if let Some(status) = self.take_exited_child()? {
                self.terminate_owned_core();
                return Err(CoreError::unavailable(format!(
                    "本地核心启动后立即退出（{}），请检查核心日志或安装。",
                    status
                )));
            }

            if Instant::now() >= deadline {
                break;
            }
            thread::sleep(CORE_START_POLL);
        }

        self.terminate_owned_core();
        let detail = last_error
            .map(|error| error.message)
            .unwrap_or_else(|| "连接文件尚未就绪。".to_string());
        Err(CoreError::unavailable(format!(
            "本地核心启动超时：{}",
            detail
        )))
    }

    fn take_exited_child(&self) -> CoreResult<Option<std::process::ExitStatus>> {
        let mut runtime = self
            .runtime
            .lock()
            .map_err(|_| CoreError::core_error("本地核心进程状态不可用。"))?;

        let exited = match runtime.owned_child.as_mut() {
            Some(child) => child
                .try_wait()
                .map_err(|_| CoreError::core_error("无法读取本地核心进程状态。"))?,
            None => None,
        };
        if exited.is_some() {
            let _ = runtime.owned_child.take();
        }
        Ok(exited)
    }

    /// Stop only the core child started by this desktop process.
    ///
    /// Safe to call repeatedly and from the application exit hook.  It never
    /// touches an already-running core discovered through the connection file,
    /// because only `owned_child` is considered.  The child is asked to stop
    /// through the IPC protocol first so the worker, database and lock are
    /// released in the documented order; a bounded wait then falls back to
    /// terminating the process if it does not exit.
    pub fn shutdown_owned_core(&self) {
        let child = self
            .runtime
            .lock()
            .ok()
            .and_then(|mut runtime| runtime.owned_child.take());
        if let Some(mut child) = child {
            self.stop_child(&mut child);
        }
    }

    fn stop_child(&self, child: &mut Child) {
        // Only the discovery file that still names this child (or a process the
        // child launched, such as the venv console launcher running python)
        // may receive a shutdown request from this process.
        if let Ok(connection) = connection::load_connection(&self.data_dir) {
            if connection.pid == child.id() || is_descendant_process(child.id(), connection.pid) {
                let _ = client::shutdown(&connection);
            }
        }

        let deadline = Instant::now() + CORE_STOP_TIMEOUT;
        loop {
            match child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) if Instant::now() < deadline => thread::sleep(CORE_START_POLL),
                _ => break,
            }
        }

        let _ = child.kill();
        let _ = child.wait();
    }

    fn terminate_owned_core(&self) {
        if let Ok(mut runtime) = self.runtime.lock() {
            if let Some(mut child) = runtime.owned_child.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

/// Whether `candidate_pid` is `root_pid` itself or one of its descendants.
///
/// A venv console script on Windows is a small launcher that runs the real
/// interpreter as a child, so the core's own PID in `core.json` can differ from
/// the PID of the executable this manager spawned.
#[cfg(windows)]
fn is_descendant_process(root_pid: u32, candidate_pid: u32) -> bool {
    use std::collections::HashMap;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    if root_pid == candidate_pid {
        return true;
    }

    // SAFETY: the snapshot handle is checked and closed on every path; the
    // PROCESSENTRY32W structure is zero-initialised with its size set, as the
    // API requires.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return false;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut parents: HashMap<u32, u32> = HashMap::new();
        if Process32FirstW(snapshot, &mut entry) != 0 {
            loop {
                parents.insert(entry.th32ProcessID, entry.th32ParentProcessID);
                if Process32NextW(snapshot, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snapshot);

        let mut current = candidate_pid;
        for _ in 0..32 {
            match parents.get(&current).copied() {
                Some(parent) if parent != 0 && parent != current => {
                    if parent == root_pid {
                        return true;
                    }
                    current = parent;
                }
                _ => return false,
            }
        }
    }
    false
}

#[cfg(not(windows))]
fn is_descendant_process(root_pid: u32, candidate_pid: u32) -> bool {
    root_pid == candidate_pid
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::api;
    use serde_json::{json, Value};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn e2e_data_dir() -> PathBuf {
        env::var_os("INFOWORLD_E2E_DATA_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                env::temp_dir().join(format!(
                    "infoworld-rust-e2e-{}",
                    SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map(|elapsed| elapsed.as_nanos())
                        .unwrap_or(0)
                ))
            })
    }

    /// Native round trip against the real Python core.
    ///
    /// Run with an installed core available:
    ///
    /// ```text
    /// $env:INFOWORLD_CORE_EXECUTABLE = "...\.venv\Scripts\infoworld.exe"
    /// cargo test -- --ignored sidecar_round_trip
    /// ```
    #[test]
    #[ignore = "requires INFOWORLD_CORE_EXECUTABLE pointing at an installed infoworld core"]
    fn sidecar_round_trip_and_graceful_shutdown() {
        let executable = env::var_os("INFOWORLD_CORE_EXECUTABLE")
            .map(PathBuf::from)
            .expect("INFOWORLD_CORE_EXECUTABLE must point at the installed infoworld executable");
        let data_dir = e2e_data_dir();
        let manager = CoreManager::new(data_dir.clone(), vec![executable]);

        let captured = manager
            .with_core(|connection| {
                api::capture_text(connection, "rust e2e note", Some("Rust E2E"), None)
            })
            .expect("capture through the real sidecar");
        assert_eq!(captured.item.title, "Rust E2E");
        assert_eq!(captured.item.content, "rust e2e note");

        let search = manager
            .with_core(|connection| api::search_items(connection, "e2e", None))
            .expect("search through the real sidecar");
        assert!(
            search.items.iter().any(|item| item.id == captured.item.id),
            "captured item must be searchable through the real core"
        );

        let fetched = manager
            .with_core(|connection| api::get_item(connection, &captured.item.id))
            .expect("get through the real sidecar")
            .expect("captured item must exist");
        assert_eq!(fetched.content, "rust e2e note");

        // Exercise the new desktop contracts through the real JSON-RPC core,
        // not only their DTO unit tests. No remote model is enabled here.
        let agent = manager
            .with_core(|connection| {
                api::agent_ask(connection, "rust e2e note", Some("rust-e2e-session"))
            })
            .expect("deterministic agent through the real sidecar");
        assert_eq!(agent.mode, "deterministic");
        assert_eq!(agent.session_id, "rust-e2e-session");
        let model = manager
            .with_core(api::get_model_settings)
            .expect("read model settings through the real sidecar");
        // A fresh data directory starts offline: no providers, no active one.
        assert_eq!(model.active_provider, "");
        assert!(!model.available);
        assert!(model.providers.is_empty());
        let storage = manager
            .with_core(api::get_storage_settings)
            .expect("read storage settings through the real sidecar");
        assert_eq!(storage.data_dir, data_dir.to_string_lossy());
        assert_eq!(storage.source, "explicit");
        assert!(!storage.can_update);

        let settings = manager
            .with_core(api::get_parsing_settings)
            .expect("read parsing settings through the real sidecar");
        assert_eq!(settings.ocr_engine, "auto");
        let mut updated = settings.clone();
        updated.ocr_engine = "off".to_string();
        let saved = manager
            .with_core(|connection| api::update_parsing_settings(connection, &updated))
            .expect("update parsing settings through the real sidecar");
        assert_eq!(saved.ocr_engine, "off");
        let parsing = manager
            .with_core(api::parsing_status)
            .expect("read parsing engine status through the real sidecar");
        assert_eq!(parsing.ocr.engine, "null");
        assert!(!parsing.ocr.available);
        updated.ocr_engine = "auto".to_string();
        manager
            .with_core(|connection| api::update_parsing_settings(connection, &updated))
            .expect("restore parsing settings");

        // Managed file capture goes through the same pipe and is parsed by the
        // resident worker; the desktop only waits for the durable job result.
        let source = data_dir.join("rust-e2e-note.html");
        std::fs::create_dir_all(&data_dir).expect("create e2e data dir");
        std::fs::write(
            &source,
            "<html><body><p>rust e2e file body</p></body></html>",
        )
        .expect("write e2e source file");
        let captured_file = manager
            .with_core(|connection| api::capture_file(connection, &source.to_string_lossy()))
            .expect("capture file through the real sidecar");
        let job_id = captured_file
            .job_id
            .clone()
            .expect("file capture must enqueue a parse job");
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let job: Value = manager
                .with_core(|connection| {
                    client::call(connection, "get_job", json!({ "job_id": job_id }))
                })
                .expect("read parse job");
            let status = job.get("status").and_then(Value::as_str).unwrap_or("");
            if status == "succeeded" {
                break;
            }
            assert!(status != "failed", "parse job failed: {job:?}");
            assert!(
                Instant::now() < deadline,
                "parse job did not succeed in time: {job:?}"
            );
            thread::sleep(Duration::from_millis(100));
        }
        let parsed_file = manager
            .with_core(|connection| api::get_item(connection, &captured_file.item.id))
            .expect("get parsed file item")
            .expect("parsed file item must exist");
        assert_eq!(parsed_file.content, "rust e2e file body");

        manager.shutdown_owned_core();
        // An orderly core deletes its own discovery file before exiting.  A
        // leftover file means the sidecar was killed instead of stopped.
        assert!(
            !connection::connection_path(&data_dir).exists(),
            "graceful shutdown must remove runtime/core.json"
        );

        let _ = std::fs::remove_dir_all(&data_dir);
    }
}

/// Production sidecar resolution interface.
///
/// The packaging step is expected to place the fixed core executable under the
/// Tauri resource directory (`bin/infoworld-core.exe`).  Until the bundle step
/// exists, developers can point `INFOWORLD_CORE_EXECUTABLE` at a built core.
pub fn sidecar_candidates(
    resource_dir: Option<&Path>,
    executable_dir: Option<&Path>,
) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(directory) = resource_dir {
        candidates.push(directory.join("bin").join("infoworld-core.exe"));
        candidates.push(directory.join("infoworld-core.exe"));
    }
    if let Some(directory) = executable_dir {
        candidates.push(directory.join("infoworld-core.exe"));
        candidates.push(directory.join("core").join("infoworld-core.exe"));
    }
    candidates
}
