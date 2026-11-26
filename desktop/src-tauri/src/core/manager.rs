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

use super::api;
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
        let mut last_error: Option<CoreError> = None;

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
    /// because only `owned_child` is considered.
    pub fn shutdown_owned_core(&self) {
        if let Ok(mut runtime) = self.runtime.lock() {
            if let Some(mut child) = runtime.owned_child.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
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
