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
    if is_cloud_placeholder_meta(path, &meta) {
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
        .map(|meta| is_cloud_placeholder_meta(path, &meta))
        .unwrap_or(false)
}

#[cfg(windows)]
fn is_cloud_placeholder_meta(_path: &Path, meta: &fs::Metadata) -> bool {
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

#[cfg(target_os = "macos")]
fn is_cloud_placeholder_meta(path: &Path, meta: &fs::Metadata) -> bool {
    use std::os::macos::fs::MetadataExt;
    const SF_DATALESS: u32 = 0x4000_0000;
    if (meta.st_flags() & SF_DATALESS) != 0 {
        return true;
    }
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.to_ascii_lowercase().ends_with(".icloud"))
}

#[cfg(not(any(windows, target_os = "macos")))]
fn is_cloud_placeholder_meta(_path: &Path, _meta: &fs::Metadata) -> bool {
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

#[cfg(target_os = "macos")]
fn detect_drive_kind_os(path: &Path) -> WatchDriveKind {
    use std::ffi::{CStr, CString};
    use std::os::unix::ffi::OsStrExt;

    use objc2::rc::autoreleasepool;
    use objc2::runtime::AnyObject;
    use objc2_foundation::{
        NSNumber, NSString, NSURLResourceKey, NSURLVolumeIsEjectableKey, NSURLVolumeIsRemovableKey,
        NSURL,
    };

    let mut probe = path;
    while !probe.exists() {
        let Some(parent) = probe.parent() else {
            break;
        };
        probe = parent;
    }

    if let Ok(c_path) = CString::new(probe.as_os_str().as_bytes()) {
        // SAFETY: zeroed `statfs` is filled by `libc::statfs` for valid C path.
        let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statfs(c_path.as_ptr(), &mut stat) } == 0 {
            if (stat.f_flags & (libc::MNT_LOCAL as u32)) == 0 {
                return WatchDriveKind::Network;
            }
            // SAFETY: `f_fstypename` is a NUL-terminated fixed C char buffer in BSD `statfs`.
            let fstype = unsafe { CStr::from_ptr(stat.f_fstypename.as_ptr()) }
                .to_string_lossy()
                .to_ascii_lowercase();
            if matches!(
                fstype.as_str(),
                "smbfs" | "nfs" | "afpfs" | "webdav" | "cifs" | "osxfuse" | "macfuse"
            ) {
                return WatchDriveKind::Network;
            }
        }
    }

    autoreleasepool(|_| {
        fn url_bool_resource(url: &NSURL, key: &NSURLResourceKey) -> bool {
            let mut value: Option<objc2::rc::Retained<AnyObject>> = None;
            // SAFETY: `NSURLVolumeIs*Key` expects an out-pointer to `id` (`NSNumber`).
            let ok = unsafe { url.getResourceValue_forKey_error(&mut value, key) }.is_ok();
            if !ok {
                return false;
            }
            value
                .and_then(|obj| obj.downcast::<NSNumber>().ok())
                .is_some_and(|num| num.boolValue())
        }

        let ns_path = NSString::from_str(&probe.to_string_lossy());
        let url = NSURL::fileURLWithPath(&ns_path);
        // SAFETY: Apple framework static keys are immutable Foundation constants.
        let is_removable = url_bool_resource(&url, unsafe { NSURLVolumeIsRemovableKey });
        let is_ejectable = url_bool_resource(&url, unsafe { NSURLVolumeIsEjectableKey });
        if is_removable || is_ejectable {
            WatchDriveKind::Removable
        } else {
            WatchDriveKind::Fixed
        }
    })
}

#[cfg(not(any(windows, target_os = "macos")))]
fn detect_drive_kind_os(_path: &Path) -> WatchDriveKind {
    WatchDriveKind::Fixed
}

/// Probe whether another process currently holds an exclusive write lock on
/// `path` (for example Blender exporting a large FBX or Office saving).
#[must_use]
pub fn is_file_write_locked(path: &Path) -> bool {
    match fs::File::open(path) {
        Ok(file) => {
            #[cfg(windows)]
            {
                let _ = file;
                false
            }
            #[cfg(unix)]
            {
                use std::os::unix::io::AsRawFd;
                let fd = file.as_raw_fd();
                // SAFETY: `fd` belongs to the live `File` handle for this call.
                let rc = unsafe { libc::flock(fd, libc::LOCK_SH | libc::LOCK_NB) };
                if rc == 0 {
                    unsafe {
                        let _ = libc::flock(fd, libc::LOCK_UN);
                    }
                    return false;
                }
                matches!(
                    std::io::Error::last_os_error().raw_os_error(),
                    Some(code) if code == libc::EWOULDBLOCK || code == libc::EAGAIN
                )
            }
            #[cfg(not(any(windows, unix)))]
            {
                let _ = file;
                false
            }
        }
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
/// / macOS `QOS_CLASS_BACKGROUND` on the current thread, restoring normal
/// QoS and priority on `Drop`.
pub struct EcoQosGuard {
    #[cfg(windows)]
    previous_priority: i32,
    #[cfg(windows)]
    throttling_applied: bool,
    #[cfg(target_os = "macos")]
    previous_qos: libc::qos_class_t,
    #[cfg(target_os = "macos")]
    previous_relprio: libc::c_int,
    #[cfg(target_os = "macos")]
    applied: bool,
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
        #[cfg(target_os = "macos")]
        {
            let mut previous_qos = libc::qos_class_t::QOS_CLASS_DEFAULT;
            let mut previous_relprio: libc::c_int = 0;
            // SAFETY: `pthread_self()` is always a valid handle for the calling thread.
            let got = unsafe {
                libc::pthread_get_qos_class_np(
                    libc::pthread_self(),
                    &mut previous_qos,
                    &mut previous_relprio,
                )
            };
            let applied = got == 0
                && unsafe {
                    libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_BACKGROUND, 0)
                } == 0;
            Self {
                previous_qos,
                previous_relprio,
                applied,
            }
        }
        #[cfg(not(any(windows, target_os = "macos")))]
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
        #[cfg(target_os = "macos")]
        {
            if self.applied {
                // SAFETY: restores the calling thread's saved QoS class and relative priority.
                unsafe {
                    let _ = libc::pthread_set_qos_class_self_np(
                        self.previous_qos,
                        self.previous_relprio,
                    );
                }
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

#[cfg(target_os = "macos")]
fn query_system_power_state() -> PowerState {
    macos_power::query_system_power_state()
}

#[cfg(not(any(windows, target_os = "macos")))]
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

#[cfg(target_os = "macos")]
fn spawn_power_broadcast_listener(sender: mpsc::Sender<PowerEvent>) -> Option<PowerListenerHandle> {
    macos_power::spawn_power_broadcast_listener(sender)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn spawn_power_broadcast_listener(
    _sender: mpsc::Sender<PowerEvent>,
) -> Option<PowerListenerHandle> {
    None
}

#[cfg(target_os = "macos")]
mod macos_power {
    use core::ffi::{c_char, c_void};
    use std::ffi::CStr;
    use std::ptr::{self, NonNull};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{mpsc, Arc};
    use std::thread;

    use block2::RcBlock;
    use core_foundation_sys::array::{CFArrayGetCount, CFArrayGetValueAtIndex, CFArrayRef};
    use core_foundation_sys::base::{kCFAllocatorDefault, CFRelease, CFRetain, CFTypeRef};
    use core_foundation_sys::dictionary::{CFDictionaryGetValue, CFDictionaryRef};
    use core_foundation_sys::number::{kCFNumberSInt64Type, CFNumberGetValue, CFNumberRef};
    use core_foundation_sys::runloop::{
        kCFRunLoopBeforeWaiting, kCFRunLoopDefaultMode, kCFRunLoopEntry, CFRunLoopActivity,
        CFRunLoopAddObserver, CFRunLoopAddSource, CFRunLoopGetCurrent, CFRunLoopObserverContext,
        CFRunLoopObserverCreate, CFRunLoopObserverRef, CFRunLoopRef, CFRunLoopRemoveObserver,
        CFRunLoopRemoveSource, CFRunLoopRun, CFRunLoopSourceRef, CFRunLoopStop, CFRunLoopWakeUp,
    };
    use core_foundation_sys::string::{
        kCFStringEncodingUTF8, CFStringCreateWithCString, CFStringGetCString, CFStringRef,
    };
    use objc2::rc::autoreleasepool;
    use objc2_foundation::{
        NSNotification, NSNotificationCenter, NSProcessInfo,
        NSProcessInfoPowerStateDidChangeNotification,
    };

    use super::{PowerEvent, PowerListenerHandle, PowerState};

    type IoObjectT = u32;
    type IoConnectT = u32;
    type IoServiceT = u32;
    type IoReturn = i32;
    type IoNotificationPortRef = *mut c_void;

    type IoPowerSourceCallbackType = extern "C" fn(context: *mut c_void);
    type IoServiceInterestCallback = extern "C" fn(
        refcon: *mut c_void,
        service: IoServiceT,
        message_type: u32,
        message_argument: *mut c_void,
    );

    const K_IO_MESSAGE_CAN_SYSTEM_SLEEP: u32 = 0xe000_0270;
    const K_IO_MESSAGE_SYSTEM_WILL_SLEEP: u32 = 0xe000_0280;
    const K_IO_MESSAGE_SYSTEM_HAS_POWERED_ON: u32 = 0xe000_0300;

    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IOPSCopyPowerSourcesInfo() -> CFTypeRef;
        fn IOPSCopyPowerSourcesList(blob: CFTypeRef) -> CFArrayRef;
        fn IOPSGetPowerSourceDescription(blob: CFTypeRef, ps: CFTypeRef) -> CFDictionaryRef;
        fn IOPSGetProvidingPowerSourceType(snapshot: CFTypeRef) -> CFStringRef;
        fn IOPSNotificationCreateRunLoopSource(
            callback: IoPowerSourceCallbackType,
            context: *mut c_void,
        ) -> CFRunLoopSourceRef;
        fn IORegisterForSystemPower(
            refcon: *mut c_void,
            the_port_ref: *mut IoNotificationPortRef,
            callback: IoServiceInterestCallback,
            notifier: *mut IoObjectT,
        ) -> IoConnectT;
        fn IODeregisterForSystemPower(notifier: *mut IoObjectT) -> IoReturn;
        fn IOAllowPowerChange(kernel_port: IoConnectT, notification_id: isize) -> IoReturn;
        fn IOServiceClose(connect: IoConnectT) -> IoReturn;
        fn IONotificationPortGetRunLoopSource(notify: IoNotificationPortRef) -> CFRunLoopSourceRef;
        fn IONotificationPortDestroy(notify: IoNotificationPortRef);
    }

    pub(super) fn query_system_power_state() -> PowerState {
        let energy_saver =
            autoreleasepool(|_| NSProcessInfo::processInfo().isLowPowerModeEnabled());

        // SAFETY: `IOPSCopyPowerSourcesInfo` returns an owned CFTypeRef (or NULL).
        let info = unsafe { IOPSCopyPowerSourcesInfo() };
        if info.is_null() {
            return PowerState {
                on_ac: true,
                battery_percent: None,
                energy_saver,
            };
        }

        // SAFETY: `IOPSGetProvidingPowerSourceType` returns a borrowed CFStringRef tied to `info`.
        let source_type = unsafe { IOPSGetProvidingPowerSourceType(info) };
        let on_ac = cf_string_to_string(source_type)
            .is_none_or(|kind| !kind.eq_ignore_ascii_case("Battery Power"));

        let mut battery_percent: Option<u8> = None;
        // SAFETY: `IOPSCopyPowerSourcesList` returns an owned CFArrayRef (or NULL).
        let list = unsafe { IOPSCopyPowerSourcesList(info) };
        if !list.is_null() {
            // SAFETY: `list` is a valid CFArrayRef.
            let count = unsafe { CFArrayGetCount(list) };
            for index in 0..count {
                // SAFETY: index is within `[0, count)`.
                let ps = unsafe { CFArrayGetValueAtIndex(list, index) };
                if ps.is_null() {
                    continue;
                }
                // SAFETY: `IOPSGetPowerSourceDescription` returns a borrowed CFDictionaryRef.
                let desc = unsafe { IOPSGetPowerSourceDescription(info, ps) };
                if desc.is_null() {
                    continue;
                }
                let current = cf_dict_get_i64(desc, c"Current Capacity");
                let max = cf_dict_get_i64(desc, c"Max Capacity");
                if let (Some(curr), Some(max_cap)) = (current, max) {
                    if max_cap > 0 {
                        let pct = ((curr.max(0) * 100) / max_cap).clamp(0, 100);
                        battery_percent = Some(pct as u8);
                        break;
                    }
                }
            }
            // SAFETY: `list` was created via Copy rule.
            unsafe { CFRelease(list.cast()) };
        }

        // SAFETY: `info` was created via Copy rule.
        unsafe { CFRelease(info) };

        PowerState {
            on_ac,
            battery_percent,
            energy_saver,
        }
    }

    fn cf_string_to_string(value: CFStringRef) -> Option<String> {
        if value.is_null() {
            return None;
        }
        let mut buf = [0 as c_char; 128];
        // SAFETY: `value` is a valid CFStringRef and `buf` holds `buf.len()` bytes.
        let ok = unsafe {
            CFStringGetCString(
                value,
                buf.as_mut_ptr(),
                buf.len() as isize,
                kCFStringEncodingUTF8,
            )
        };
        if ok == 0 {
            return None;
        }
        // SAFETY: `CFStringGetCString` guarantees NUL termination on success.
        Some(
            unsafe { CStr::from_ptr(buf.as_ptr()) }
                .to_string_lossy()
                .into_owned(),
        )
    }

    fn cf_dict_get_i64(dict: CFDictionaryRef, key: &CStr) -> Option<i64> {
        // SAFETY: creates a temporary CFString key and releases it before returning.
        let key_ref = unsafe {
            CFStringCreateWithCString(kCFAllocatorDefault, key.as_ptr(), kCFStringEncodingUTF8)
        };
        if key_ref.is_null() {
            return None;
        }
        // SAFETY: `dict` and `key_ref` are valid CF references.
        let raw = unsafe { CFDictionaryGetValue(dict, key_ref.cast()) };
        // SAFETY: `key_ref` was created with Create rule.
        unsafe { CFRelease(key_ref.cast()) };
        if raw.is_null() {
            return None;
        }
        let mut out: i64 = 0;
        // SAFETY: power capacity entries in IOPS dictionaries are CFNumber integers.
        let ok = unsafe {
            CFNumberGetValue(
                raw as CFNumberRef,
                kCFNumberSInt64Type,
                (&raw mut out).cast(),
            )
        };
        ok.then_some(out)
    }

    struct MacosPowerContext {
        sender: mpsc::Sender<PowerEvent>,
        root_port: IoConnectT,
    }

    extern "C" fn iops_callback(context: *mut c_void) {
        if context.is_null() {
            return;
        }
        // SAFETY: `context` points to the live `MacosPowerContext` owned by the runloop thread.
        let ctx = unsafe { &*(context as *const MacosPowerContext) };
        let _ = ctx
            .sender
            .send(PowerEvent::StatusChanged(query_system_power_state()));
    }

    extern "C" fn system_power_callback(
        refcon: *mut c_void,
        _service: IoServiceT,
        message_type: u32,
        message_argument: *mut c_void,
    ) {
        if refcon.is_null() {
            return;
        }
        // SAFETY: `refcon` points to the live `MacosPowerContext` owned by the runloop thread.
        let ctx = unsafe { &*(refcon as *const MacosPowerContext) };
        match message_type {
            K_IO_MESSAGE_CAN_SYSTEM_SLEEP => {
                if ctx.root_port != 0 {
                    // SAFETY: acknowledge sleep permission immediately so system sleep never hangs.
                    unsafe {
                        let _ = IOAllowPowerChange(ctx.root_port, message_argument as isize);
                    }
                }
            }
            K_IO_MESSAGE_SYSTEM_WILL_SLEEP => {
                let _ = ctx.sender.send(PowerEvent::Suspend);
                if ctx.root_port != 0 {
                    // SAFETY: acknowledge sleep transition promptly after emitting `Suspend`.
                    unsafe {
                        let _ = IOAllowPowerChange(ctx.root_port, message_argument as isize);
                    }
                }
            }
            K_IO_MESSAGE_SYSTEM_HAS_POWERED_ON => {
                let _ = ctx.sender.send(PowerEvent::Resume);
            }
            _ => {}
        }
    }

    extern "C" fn stop_observer_callback(
        _observer: CFRunLoopObserverRef,
        _activity: CFRunLoopActivity,
        info: *mut c_void,
    ) {
        if info.is_null() {
            return;
        }
        // SAFETY: `info` points to `Arc<AtomicBool>` kept alive until observer removal.
        let stopped = unsafe { &*(info as *const AtomicBool) };
        if stopped.load(Ordering::Acquire) {
            // SAFETY: runs on the power thread's own `CFRunLoop`.
            unsafe { CFRunLoopStop(CFRunLoopGetCurrent()) };
        }
    }

    pub(super) fn spawn_power_broadcast_listener(
        sender: mpsc::Sender<PowerEvent>,
    ) -> Option<PowerListenerHandle> {
        let (ready_tx, ready_rx) = mpsc::sync_channel::<usize>(1);
        let stopped = Arc::new(AtomicBool::new(false));
        let stopped_for_thread = Arc::clone(&stopped);

        let join = thread::Builder::new()
            .name("iw-macos-power".to_owned())
            .spawn(move || {
                // SAFETY: `CFRunLoopGetCurrent()` returns the thread's runloop; we retain it for
                // the caller's stop handle and release both references cleanly.
                let rl = unsafe { CFRunLoopGetCurrent() };
                unsafe { CFRetain(rl.cast()) };

                let ctx_ptr = Box::into_raw(Box::new(MacosPowerContext {
                    sender: sender.clone(),
                    root_port: 0,
                }));

                let obs_flag_ptr = Arc::into_raw(Arc::clone(&stopped_for_thread));
                let mut obs_ctx = CFRunLoopObserverContext {
                    version: 0,
                    info: obs_flag_ptr as *mut c_void,
                    retain: None,
                    release: None,
                    copyDescription: None,
                };
                // SAFETY: `obs_ctx` stays alive until `CFRunLoopRemoveObserver` below.
                let observer_ref = unsafe {
                    CFRunLoopObserverCreate(
                        kCFAllocatorDefault,
                        kCFRunLoopEntry | kCFRunLoopBeforeWaiting,
                        1,
                        0,
                        stop_observer_callback,
                        &mut obs_ctx,
                    )
                };
                if !observer_ref.is_null() {
                    unsafe {
                        CFRunLoopAddObserver(rl, observer_ref, kCFRunLoopDefaultMode);
                    }
                }

                // SAFETY: `ctx_ptr` remains valid until after `CFRunLoopRun` exits and all
                // sources are removed.
                let iops_src =
                    unsafe { IOPSNotificationCreateRunLoopSource(iops_callback, ctx_ptr.cast()) };
                if !iops_src.is_null() {
                    unsafe {
                        CFRunLoopAddSource(rl, iops_src, kCFRunLoopDefaultMode);
                    }
                }

                let mut notify_port: IoNotificationPortRef = ptr::null_mut();
                let mut notifier: IoObjectT = 0;
                // SAFETY: `notify_port` and `notifier` are valid stack out-pointers.
                let root_port = unsafe {
                    IORegisterForSystemPower(
                        ctx_ptr.cast(),
                        &mut notify_port,
                        system_power_callback,
                        &mut notifier,
                    )
                };
                let mut sys_src: CFRunLoopSourceRef = ptr::null_mut();
                if root_port != 0 {
                    // SAFETY: single-thread setup before entering `CFRunLoopRun`.
                    unsafe {
                        (*ctx_ptr).root_port = root_port;
                        if !notify_port.is_null() {
                            sys_src = IONotificationPortGetRunLoopSource(notify_port);
                            if !sys_src.is_null() {
                                CFRunLoopAddSource(rl, sys_src, kCFRunLoopDefaultMode);
                            }
                        }
                    }
                }

                let low_power_block = RcBlock::new(move |_: NonNull<NSNotification>| {
                    let _ = sender.send(PowerEvent::StatusChanged(query_system_power_state()));
                });
                // SAFETY: standard Foundation notification observer removed before thread exit.
                let ns_observer = unsafe {
                    NSNotificationCenter::defaultCenter()
                        .addObserverForName_object_queue_usingBlock(
                            Some(NSProcessInfoPowerStateDidChangeNotification),
                            None,
                            None,
                            &low_power_block,
                        )
                };

                let _ = ready_tx.send(rl as usize);
                if !stopped_for_thread.load(Ordering::Acquire) {
                    // SAFETY: runs this thread's `CFRunLoop` until stopped by `PowerListenerHandle`.
                    unsafe { CFRunLoopRun() };
                }

                // SAFETY: remove observer, runloop sources and IOKit registration before freeing
                // `ctx_ptr` and `obs_flag_ptr`.
                unsafe {
                    let observer_obj: &objc2::runtime::AnyObject = (*ns_observer).as_ref();
                    NSNotificationCenter::defaultCenter().removeObserver(observer_obj);
                    if !iops_src.is_null() {
                        CFRunLoopRemoveSource(rl, iops_src, kCFRunLoopDefaultMode);
                        CFRelease(iops_src.cast());
                    }
                    if !sys_src.is_null() {
                        CFRunLoopRemoveSource(rl, sys_src, kCFRunLoopDefaultMode);
                    }
                    if root_port != 0 {
                        let _ = IODeregisterForSystemPower(&mut notifier);
                        let _ = IOServiceClose(root_port);
                    }
                    if !notify_port.is_null() {
                        IONotificationPortDestroy(notify_port);
                    }
                    if !observer_ref.is_null() {
                        CFRunLoopRemoveObserver(rl, observer_ref, kCFRunLoopDefaultMode);
                        CFRelease(observer_ref.cast());
                    }
                    drop(Arc::from_raw(obs_flag_ptr));
                    drop(Box::from_raw(ctx_ptr));
                }
            })
            .ok()?;

        let Ok(rl_addr) = ready_rx.recv() else {
            stopped.store(true, Ordering::Release);
            let _ = join.join();
            return None;
        };

        Some(PowerListenerHandle::new(move || {
            stopped.store(true, Ordering::Release);
            let rl = rl_addr as CFRunLoopRef;
            if !rl.is_null() {
                // SAFETY: `rl` was retained for this handle before being sent over `ready_rx`.
                unsafe {
                    CFRunLoopStop(rl);
                    CFRunLoopWakeUp(rl);
                    CFRelease(rl.cast());
                }
            }
            let _ = join.join();
        }))
    }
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

    #[cfg(target_os = "macos")]
    #[test]
    fn icloud_suffix_is_detected_as_cloud_placeholder_without_opening() {
        let dir = inflow_testkit::TempDataDir::new();
        let placeholder = dir.join(".report.pdf.icloud");
        fs::write(&placeholder, b"placeholder").expect("write icloud placeholder");
        assert!(is_cloud_placeholder(&placeholder));
        assert_eq!(
            stat_file_meta(&placeholder),
            FileStatOutcome::CloudPlaceholder
        );
    }

    #[cfg(unix)]
    #[test]
    fn unix_flock_write_lock_is_detected() {
        use std::os::unix::io::AsRawFd;

        let dir = inflow_testkit::TempDataDir::new();
        let file_path = dir.join("locked.bin");
        let writer = fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .read(true)
            .open(&file_path)
            .expect("open lock target");
        let rc = unsafe { libc::flock(writer.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        assert_eq!(rc, 0, "acquire exclusive flock");
        assert!(is_file_write_locked(&file_path));

        let unlock_rc = unsafe { libc::flock(writer.as_raw_fd(), libc::LOCK_UN) };
        assert_eq!(unlock_rc, 0, "release flock");
        drop(writer);
        assert!(!is_file_write_locked(&file_path));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_eco_qos_guard_switches_to_background_and_restores() {
        let mut before = libc::qos_class_t::QOS_CLASS_DEFAULT;
        let mut rel = 0;
        let rc =
            unsafe { libc::pthread_get_qos_class_np(libc::pthread_self(), &mut before, &mut rel) };
        assert_eq!(rc, 0);

        {
            let _guard = EcoQosGuard::enter();
            let mut during = libc::qos_class_t::QOS_CLASS_DEFAULT;
            let mut during_rel = 0;
            let rc_during = unsafe {
                libc::pthread_get_qos_class_np(libc::pthread_self(), &mut during, &mut during_rel)
            };
            assert_eq!(rc_during, 0);
            assert_eq!(
                during as u32,
                libc::qos_class_t::QOS_CLASS_BACKGROUND as u32
            );
        }

        let mut after = libc::qos_class_t::QOS_CLASS_DEFAULT;
        let mut after_rel = 0;
        let rc_after = unsafe {
            libc::pthread_get_qos_class_np(libc::pthread_self(), &mut after, &mut after_rel)
        };
        assert_eq!(rc_after, 0);
        assert_eq!(after as u32, before as u32);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_power_monitor_and_drive_kind_work_on_host() {
        let dir = inflow_testkit::TempDataDir::new();
        assert_ne!(detect_drive_kind(dir.path()), WatchDriveKind::Network);

        let monitor = SystemPowerMonitor::new();
        let state = monitor.current_state();
        if let Some(pct) = state.battery_percent {
            assert!(pct <= 100);
        }
        let (tx, _rx) = mpsc::channel();
        let handle = monitor.subscribe(tx).expect("macOS power listener starts");
        drop(handle);
    }
}
