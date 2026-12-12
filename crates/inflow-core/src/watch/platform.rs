//! Platform-aware power monitoring, Win32 EcoQoS thread throttling, OneDrive
//! cloud-placeholder detection, drive-type inspection and write-lock probing.
//!
//! All Windows APIs use the workspace's existing `windows = "0.62"` crate. On
//! non-Windows targets every helper compiles cleanly with honest safe fallbacks.

use std::fs;
use std::path::Path;
use std::sync::mpsc;
use std::time::SystemTime;

use inflow_storage::watch::WatchDriveKind;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::settings::{WatchPowerMode, WatchSettings};

/// Effective power profile governing watch debouncing, heavy-job deferral and
/// background re-analysis pauses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum PowerProfile {
    /// Connected to AC power (normal responsiveness, EcoQoS on watch jobs).
    Ac,
    /// Running on battery above the safety threshold (longer debounce, heavy jobs deferred).
    Battery,
    /// Windows Energy Saver enabled, battery at/below threshold, or `ac_only` on battery:
    /// all automatic re-analysis is deferred until power returns.
    EcoSaver,
}

impl PowerProfile {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ac => "ac",
            Self::Battery => "battery",
            Self::EcoSaver => "eco_saver",
        }
    }
}

/// Raw OS power telemetry snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PowerState {
    pub on_ac: bool,
    pub battery_percent: Option<u8>,
    pub energy_saver: bool,
}

impl Default for PowerState {
    fn default() -> Self {
        Self {
            on_ac: true,
            battery_percent: None,
            energy_saver: false,
        }
    }
}

impl PowerState {
    /// Resolve the effective [`PowerProfile`] under the user's [`WatchSettings`].
    #[must_use]
    pub fn effective_profile(&self, settings: &WatchSettings) -> PowerProfile {
        if self.on_ac {
            return match settings.power_mode {
                WatchPowerMode::Eco => PowerProfile::Battery,
                WatchPowerMode::Auto | WatchPowerMode::AcOnly | WatchPowerMode::Performance => {
                    PowerProfile::Ac
                }
            };
        }
        // Running on battery:
        if settings.power_mode == WatchPowerMode::AcOnly {
            return PowerProfile::EcoSaver;
        }
        if self.energy_saver {
            return PowerProfile::EcoSaver;
        }
        if let Some(pct) = self.battery_percent {
            if pct <= settings.battery_pause_threshold_percent {
                return PowerProfile::EcoSaver;
            }
        }
        match settings.power_mode {
            WatchPowerMode::Performance => PowerProfile::Ac,
            WatchPowerMode::Auto | WatchPowerMode::Eco => PowerProfile::Battery,
            WatchPowerMode::AcOnly => PowerProfile::EcoSaver,
        }
    }
}

/// Asynchronous OS power notifications delivered to the watch scheduler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerEvent {
    StatusChanged(PowerState),
    Suspend,
    Resume,
}

/// Handle keeping a background OS power listener alive; stops cleanly on `Drop`.
pub struct PowerListenerHandle {
    stop_fn: Option<Box<dyn FnOnce() + Send>>,
}

impl PowerListenerHandle {
    #[must_use]
    pub fn new(stop_fn: impl FnOnce() + Send + 'static) -> Self {
        Self {
            stop_fn: Some(Box::new(stop_fn)),
        }
    }
}

impl Drop for PowerListenerHandle {
    fn drop(&mut self) {
        if let Some(stop) = self.stop_fn.take() {
            stop();
        }
    }
}

/// Injectable power monitor abstraction (real Windows broadcast listener in
/// production; deterministic mock in unit/integration tests).
pub trait PowerMonitor: Send + Sync {
    /// Snapshot the current OS power status synchronously.
    fn current_state(&self) -> PowerState;

    /// Optionally start forwarding power/suspend/resume events to `sender`.
    fn subscribe(&self, _sender: mpsc::Sender<PowerEvent>) -> Option<PowerListenerHandle> {
        None
    }
}

/// Production OS power monitor (Win32 `GetSystemPowerStatus` + `WM_POWERBROADCAST`).
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemPowerMonitor;

impl SystemPowerMonitor {
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl PowerMonitor for SystemPowerMonitor {
    fn current_state(&self) -> PowerState {
        query_system_power_state()
    }

    fn subscribe(&self, sender: mpsc::Sender<PowerEvent>) -> Option<PowerListenerHandle> {
        spawn_power_broadcast_listener(sender)
    }
}

/// Cheap file metadata probe result (zero file bytes opened).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileStatOutcome {
    Ready { size_bytes: u64, mtime_us: i64 },
    CloudPlaceholder,
    Missing,
    Inaccessible,
}

/// Inspect a file's attributes and metadata WITHOUT opening its bytes.
///
/// Crucially checks Windows OneDrive / iCloud cloud-placeholder bits first so
/// inflow never silently forces hydration of cloud-only files.
#[must_use]
pub fn stat_file_meta(path: &Path) -> FileStatOutcome {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(error) => {
            return match error.kind() {
                std::io::ErrorKind::NotFound => FileStatOutcome::Missing,
                _ => FileStatOutcome::Inaccessible,
            };
        }
    };
    if is_cloud_placeholder_meta(&meta) {
        return FileStatOutcome::CloudPlaceholder;
    }
    if meta.file_type().is_symlink() || !meta.is_file() {
        return FileStatOutcome::Inaccessible;
    }
    let mtime_us = meta
        .modified()
        .ok()
        .and_then(system_time_to_micros)
        .unwrap_or(0);
    FileStatOutcome::Ready {
        size_bytes: meta.len(),
        mtime_us,
    }
}

#[must_use]
pub fn system_time_to_micros(value: SystemTime) -> Option<i64> {
    let dt: chrono::DateTime<chrono::Utc> = value.into();
    Some(dt.timestamp_micros())
}

/// Check whether `path` is a cloud-only placeholder (OneDrive Files On-Demand).
#[must_use]
pub fn is_cloud_placeholder(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|meta| is_cloud_placeholder_meta(&meta))
        .unwrap_or(false)
}

#[cfg(windows)]
fn is_cloud_placeholder_meta(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_OFFLINE: u32 = 0x0000_1000;
    const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x0004_0000;
    const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
    let attrs = meta.file_attributes();
    (attrs
        & (FILE_ATTRIBUTE_OFFLINE
            | FILE_ATTRIBUTE_RECALL_ON_OPEN
            | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS))
        != 0
}

#[cfg(not(windows))]
fn is_cloud_placeholder_meta(_meta: &fs::Metadata) -> bool {
    false
}

/// Detect whether `path` resides on a fixed, removable, or network drive.
#[must_use]
pub fn detect_drive_kind(path: &Path) -> WatchDriveKind {
    let raw = path.to_string_lossy();
    if raw.starts_with(r"\\") && !raw.starts_with(r"\\?\") {
        return WatchDriveKind::Network;
    }
    if raw.starts_with(r"\\?\UNC\") {
        return WatchDriveKind::Network;
    }
    detect_drive_kind_os(path)
}

#[cfg(windows)]
fn detect_drive_kind_os(path: &Path) -> WatchDriveKind {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::GetDriveTypeW;

    const DRIVE_REMOVABLE: u32 = 2;
    const DRIVE_FIXED: u32 = 3;
    const DRIVE_REMOTE: u32 = 4;

    let text = path.to_string_lossy();
    let stripped = text.strip_prefix(r"\\?\").unwrap_or(&text);
    let bytes = stripped.as_bytes();
    if bytes.len() < 2 || bytes[1] != b':' {
        return WatchDriveKind::Unknown;
    }
    let root = format!("{}:\\", bytes[0] as char);
    let wide: Vec<u16> = std::ffi::OsStr::new(&root)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: `wide` is NUL-terminated UTF-16 valid for the call duration.
    let kind = unsafe { GetDriveTypeW(PCWSTR(wide.as_ptr())) };
    match kind {
        DRIVE_FIXED => WatchDriveKind::Fixed,
        DRIVE_REMOVABLE => WatchDriveKind::Removable,
        DRIVE_REMOTE => WatchDriveKind::Network,
        _ => WatchDriveKind::Unknown,
    }
}

#[cfg(not(windows))]
fn detect_drive_kind_os(_path: &Path) -> WatchDriveKind {
    WatchDriveKind::Fixed
}

/// Probe whether another process currently holds an exclusive write lock on
/// `path` (for example Blender exporting a large FBX or Office saving).
#[must_use]
pub fn is_file_write_locked(path: &Path) -> bool {
    match fs::File::open(path) {
        Ok(_) => false,
        Err(error) => {
            #[cfg(windows)]
            {
                // ERROR_SHARING_VIOLATION (32) or ERROR_LOCK_VIOLATION (33)
                matches!(error.raw_os_error(), Some(32 | 33))
            }
            #[cfg(not(windows))]
            {
                let _ = error;
                false
            }
        }
    }
}

/// RAII guard that enables Windows EcoQoS (`THREAD_POWER_THROTTLING_EXECUTION_SPEED`)
/// and `THREAD_PRIORITY_BELOW_NORMAL` on the current thread, restoring normal
/// QoS and priority on `Drop`.
pub struct EcoQosGuard {
    #[cfg(windows)]
    previous_priority: i32,
    #[cfg(windows)]
    throttling_applied: bool,
}

impl EcoQosGuard {
    /// Enter EcoQoS mode on the calling thread.
    #[must_use]
    pub fn enter() -> Self {
        #[cfg(windows)]
        {
            use windows::Win32::System::Threading::{
                GetCurrentThread, GetThreadPriority, SetThreadInformation, SetThreadPriority,
                ThreadPowerThrottling, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
                PROCESS_POWER_THROTTLING_EXECUTION_SPEED, THREAD_POWER_THROTTLING_STATE,
                THREAD_PRIORITY_BELOW_NORMAL,
            };

            // SAFETY: operates strictly on the calling thread's pseudo-handle.
            unsafe {
                let thread = GetCurrentThread();
                let previous_priority = GetThreadPriority(thread);
                let _ = SetThreadPriority(thread, THREAD_PRIORITY_BELOW_NORMAL);
                let state = THREAD_POWER_THROTTLING_STATE {
                    Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
                    ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
                    StateMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
                };
                let applied = SetThreadInformation(
                    thread,
                    ThreadPowerThrottling,
                    (&raw const state).cast(),
                    std::mem::size_of::<THREAD_POWER_THROTTLING_STATE>() as u32,
                )
                .is_ok();
                Self {
                    previous_priority,
                    throttling_applied: applied,
                }
            }
        }
        #[cfg(not(windows))]
        {
            Self {}
        }
    }
}

impl Drop for EcoQosGuard {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            use windows::Win32::System::Threading::{
                GetCurrentThread, SetThreadInformation, SetThreadPriority, ThreadPowerThrottling,
                PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
                THREAD_POWER_THROTTLING_STATE, THREAD_PRIORITY,
            };

            // SAFETY: restores the calling thread's QoS and priority before returning.
            unsafe {
                let thread = GetCurrentThread();
                if self.throttling_applied {
                    let state = THREAD_POWER_THROTTLING_STATE {
                        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
                        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
                        StateMask: 0,
                    };
                    let _ = SetThreadInformation(
                        thread,
                        ThreadPowerThrottling,
                        (&raw const state).cast(),
                        std::mem::size_of::<THREAD_POWER_THROTTLING_STATE>() as u32,
                    );
                }
                let _ = SetThreadPriority(thread, THREAD_PRIORITY(self.previous_priority));
            }
        }
    }
}

#[cfg(windows)]
fn query_system_power_state() -> PowerState {
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: `status` is valid writable memory for `GetSystemPowerStatus`.
    let ok = unsafe { GetSystemPowerStatus(&raw mut status) }.is_ok();
    if !ok {
        return PowerState::default();
    }
    // ACLineStatus: 0 = Offline (battery), 1 = Online (AC), 255 = Unknown.
    let on_ac = status.ACLineStatus != 0;
    let battery_percent = if status.BatteryLifePercent <= 100 {
        Some(status.BatteryLifePercent)
    } else {
        None
    };
    // SystemStatusFlag: 1 = Battery Saver is on.
    let energy_saver = status.SystemStatusFlag == 1;
    PowerState {
        on_ac,
        battery_percent,
        energy_saver,
    }
}

#[cfg(not(windows))]
fn query_system_power_state() -> PowerState {
    PowerState::default()
}

#[cfg(windows)]
fn spawn_power_broadcast_listener(sender: mpsc::Sender<PowerEvent>) -> Option<PowerListenerHandle> {
    use core::ffi::c_void;
    use std::sync::Mutex;

    use windows::core::{PCSTR, PCWSTR};
    use windows::Win32::Foundation::FreeLibrary;
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

    const DEVICE_NOTIFY_CALLBACK: u32 = 2;
    const PBT_APMSUSPEND: u32 = 0x0004;
    const PBT_APMRESUMESUSPEND: u32 = 0x0007;
    const PBT_APMRESUMEAUTOMATIC: u32 = 0x0012;
    const PBT_POWERSETTINGCHANGE: u32 = 0x8013;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct RawGuid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    // Standard Win32 power-setting GUIDs from `winnt.h`.
    const GUID_ACDC_POWER_SOURCE: RawGuid = RawGuid {
        data1: 0x5d3e_9a59,
        data2: 0xe9d5,
        data3: 0x4b00,
        data4: [0xa6, 0xbd, 0xff, 0x34, 0xff, 0x51, 0x65, 0x48],
    };
    const GUID_BATTERY_PERCENTAGE_REMAINING: RawGuid = RawGuid {
        data1: 0xa7ad_8041,
        data2: 0xb45a,
        data3: 0x4cae,
        data4: [0x87, 0xa3, 0xee, 0xcb, 0xb4, 0x68, 0xa9, 0xe1],
    };
    const GUID_POWER_SAVING_STATUS: RawGuid = RawGuid {
        data1: 0xe009_58c0,
        data2: 0xc213,
        data3: 0x4ace,
        data4: [0xac, 0x77, 0xfe, 0xcc, 0xed, 0x2e, 0xee, 0xa5],
    };

    type PowerCallbackFn = unsafe extern "system" fn(
        context: *const c_void,
        event_type: u32,
        setting: *const c_void,
    ) -> u32;

    #[repr(C)]
    struct DeviceNotifySubscribeParameters {
        callback: PowerCallbackFn,
        context: *const c_void,
    }

    type RegisterSuspendFn = unsafe extern "system" fn(
        flags: u32,
        recipient: *const c_void,
        handle: *mut *mut c_void,
    ) -> u32;
    type UnregisterSuspendFn = unsafe extern "system" fn(handle: *mut c_void) -> u32;
    type RegisterSettingFn = unsafe extern "system" fn(
        setting_guid: *const RawGuid,
        flags: u32,
        recipient: *const c_void,
        handle: *mut *mut c_void,
    ) -> u32;
    type UnregisterSettingFn = unsafe extern "system" fn(handle: *mut c_void) -> u32;

    struct PowerCallbackContext {
        sender: Mutex<mpsc::Sender<PowerEvent>>,
    }

    unsafe extern "system" fn power_callback(
        context: *const c_void,
        event_type: u32,
        _setting: *const c_void,
    ) -> u32 {
        if context.is_null() {
            return 0;
        }
        let ctx = &*context.cast::<PowerCallbackContext>();
        let event = match event_type {
            PBT_APMSUSPEND => Some(PowerEvent::Suspend),
            PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND => Some(PowerEvent::Resume),
            PBT_POWERSETTINGCHANGE => Some(PowerEvent::StatusChanged(query_system_power_state())),
            _ => None,
        };
        if let Some(ev) = event {
            if let Ok(tx) = ctx.sender.lock() {
                let _ = tx.send(ev);
            }
        }
        0
    }

    // Load `powrprof.dll` dynamically via kernel32 so headless/CLI/sandboxed
    // processes never statically import `user32.dll` or fail DLL init.
    const DLL_NAME: &[u16] = &[
        b'p' as u16,
        b'o' as u16,
        b'w' as u16,
        b'r' as u16,
        b'p' as u16,
        b'r' as u16,
        b'o' as u16,
        b'f' as u16,
        b'.' as u16,
        b'd' as u16,
        b'l' as u16,
        b'l' as u16,
        0,
    ];

    // SAFETY: NUL-terminated ASCII/UTF-16 names and verified Win32 powrprof signatures.
    unsafe {
        let Ok(module) = LoadLibraryW(PCWSTR(DLL_NAME.as_ptr())) else {
            return None;
        };

        let reg_suspend: Option<RegisterSuspendFn> = GetProcAddress(
            module,
            PCSTR(c"PowerRegisterSuspendResumeNotification".as_ptr().cast()),
        )
        .map(|f| std::mem::transmute(f));
        let unreg_suspend: Option<UnregisterSuspendFn> = GetProcAddress(
            module,
            PCSTR(c"PowerUnregisterSuspendResumeNotification".as_ptr().cast()),
        )
        .map(|f| std::mem::transmute(f));
        let reg_setting: Option<RegisterSettingFn> = GetProcAddress(
            module,
            PCSTR(c"PowerSettingRegisterNotification".as_ptr().cast()),
        )
        .map(|f| std::mem::transmute(f));
        let unreg_setting: Option<UnregisterSettingFn> = GetProcAddress(
            module,
            PCSTR(c"PowerSettingUnregisterNotification".as_ptr().cast()),
        )
        .map(|f| std::mem::transmute(f));

        let ctx_ptr = Box::into_raw(Box::new(PowerCallbackContext {
            sender: Mutex::new(sender),
        }));
        let params = DeviceNotifySubscribeParameters {
            callback: power_callback,
            context: ctx_ptr.cast(),
        };

        let mut suspend_handle: *mut c_void = std::ptr::null_mut();
        if let (Some(reg), Some(_)) = (reg_suspend, unreg_suspend) {
            let status = reg(
                DEVICE_NOTIFY_CALLBACK,
                (&raw const params).cast(),
                &raw mut suspend_handle,
            );
            if status != 0 {
                suspend_handle = std::ptr::null_mut();
            }
        }

        let mut setting_handles: Vec<usize> = Vec::with_capacity(3);
        if let (Some(reg), Some(_)) = (reg_setting, unreg_setting) {
            for guid in [
                &GUID_ACDC_POWER_SOURCE,
                &GUID_BATTERY_PERCENTAGE_REMAINING,
                &GUID_POWER_SAVING_STATUS,
            ] {
                let mut h: *mut c_void = std::ptr::null_mut();
                let status = reg(
                    guid,
                    DEVICE_NOTIFY_CALLBACK,
                    (&raw const params).cast(),
                    &raw mut h,
                );
                if status == 0 && !h.is_null() {
                    setting_handles.push(h as usize);
                }
            }
        }

        if suspend_handle.is_null() && setting_handles.is_empty() {
            drop(Box::from_raw(ctx_ptr));
            let _ = FreeLibrary(module);
            return None;
        }

        let suspend_addr = suspend_handle as usize;
        let ctx_addr = ctx_ptr as usize;
        let module_addr = module.0 as usize;

        Some(PowerListenerHandle::new(move || {
            // Unregister every callback BEFORE freeing context or unloading powrprof.dll.
            if suspend_addr != 0 {
                if let Some(unreg) = unreg_suspend {
                    let _ = unreg(suspend_addr as *mut c_void);
                }
            }
            if let Some(unreg) = unreg_setting {
                for addr in setting_handles {
                    let _ = unreg(addr as *mut c_void);
                }
            }
            drop(Box::from_raw(ctx_addr as *mut PowerCallbackContext));
            let _ = FreeLibrary(windows::Win32::Foundation::HMODULE(
                module_addr as *mut c_void,
            ));
        }))
    }
}

#[cfg(not(windows))]
fn spawn_power_broadcast_listener(
    _sender: mpsc::Sender<PowerEvent>,
) -> Option<PowerListenerHandle> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_profile_matrix_respects_battery_saver_and_mode() {
        let auto = WatchSettings::default();
        assert_eq!(
            PowerState {
                on_ac: true,
                battery_percent: Some(100),
                energy_saver: false
            }
            .effective_profile(&auto),
            PowerProfile::Ac
        );
        assert_eq!(
            PowerState {
                on_ac: false,
                battery_percent: Some(65),
                energy_saver: false
            }
            .effective_profile(&auto),
            PowerProfile::Battery
        );
        assert_eq!(
            PowerState {
                on_ac: false,
                battery_percent: Some(20),
                energy_saver: false
            }
            .effective_profile(&auto),
            PowerProfile::EcoSaver
        );
        assert_eq!(
            PowerState {
                on_ac: false,
                battery_percent: Some(80),
                energy_saver: true
            }
            .effective_profile(&auto),
            PowerProfile::EcoSaver
        );

        let ac_only = WatchSettings {
            power_mode: WatchPowerMode::AcOnly,
            ..auto
        };
        assert_eq!(
            PowerState {
                on_ac: false,
                battery_percent: Some(95),
                energy_saver: false
            }
            .effective_profile(&ac_only),
            PowerProfile::EcoSaver
        );
    }

    #[test]
    fn eco_qos_guard_enters_and_restores_cleanly() {
        let guard = EcoQosGuard::enter();
        drop(guard);
    }

    #[test]
    fn unc_paths_are_classified_as_network_drives() {
        assert_eq!(
            detect_drive_kind(Path::new(r"\\fileserver\shared\doc.md")),
            WatchDriveKind::Network
        );
    }
}
