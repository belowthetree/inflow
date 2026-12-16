//! macOS 14+ `NSServices` provider (`Info.plist`) and optional Finder Quick Action
//! (`.workflow`) bundle management.
//!
//! Never replaces Tauri's `NSApplicationDelegate`, never spawns child shell
//! processes from Rust, and validates bundle paths against `/Volumes/` and
//! `/AppTranslocation/` before writing user-level Services.

#[cfg(any(target_os = "macos", test))]
use std::fs;
#[cfg(any(target_os = "macos", test))]
use std::path::{Path, PathBuf};

#[cfg(any(target_os = "macos", test))]
use inflow_core::Locale;

#[cfg(any(target_os = "macos", test))]
pub(crate) const QUICK_ACTION_NAME: &str = "添加到信息流.workflow";
#[cfg(any(target_os = "macos", test))]
const QUICK_ACTION_NAME_EN: &str = "Save to inflow.workflow";
#[cfg(any(target_os = "macos", test))]
pub(crate) const QUICK_ACTION_BUNDLE_ID: &str = "app.inflow.desktop.quick-action";
#[cfg(target_os = "macos")]
pub(crate) const MACOS_SERVICE_SOURCE_APP: &str = "macos_service";

#[cfg(any(target_os = "macos", test))]
pub(crate) const fn quick_action_name(locale: Locale) -> &'static str {
    match locale {
        Locale::ZhCn => QUICK_ACTION_NAME,
        Locale::En => QUICK_ACTION_NAME_EN,
    }
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn resolve_quick_action_dir_for_locale(home: &Path, locale: Locale) -> PathBuf {
    home.join("Library")
        .join("Services")
        .join(quick_action_name(locale))
}

#[cfg(test)]
pub(crate) fn resolve_quick_action_dir(home: &Path) -> PathBuf {
    resolve_quick_action_dir_for_locale(home, Locale::ZhCn)
}

#[cfg(any(target_os = "macos", test))]
fn escape_posix_single_quoted(raw: &str) -> String {
    format!("'{}'", raw.replace('\'', "'\\''"))
}

/// Renders the `Contents/Info.plist` descriptor for Finder's Quick Action workflow.
#[cfg(test)]
pub(crate) fn render_quick_action_info_plist() -> String {
    render_quick_action_info_plist_for_locale(Locale::ZhCn)
}

/// Renders the `Contents/Info.plist` descriptor for Finder's Quick Action workflow in `locale`.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn render_quick_action_info_plist_for_locale(locale: Locale) -> String {
    let escaped_bundle_id = crate::autostart::escape_xml_text(QUICK_ACTION_BUNDLE_ID);
    let escaped_label = crate::autostart::escape_xml_text(crate::context_menu::menu_label(locale));
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
<plist version=\"1.0\">\n\
<dict>\n\
  <key>CFBundleIdentifier</key>\n\
  <string>{escaped_bundle_id}</string>\n\
  <key>CFBundleName</key>\n\
  <string>{escaped_label}</string>\n\
  <key>NSServices</key>\n\
  <array>\n\
    <dict>\n\
      <key>NSBackgroundColorName</key>\n\
      <string>background</string>\n\
      <key>NSIconName</key>\n\
      <string>NSActionTemplate</string>\n\
      <key>NSMenuItem</key>\n\
      <dict>\n\
        <key>default</key>\n\
        <string>{escaped_label}</string>\n\
      </dict>\n\
      <key>NSMessage</key>\n\
      <string>runWorkflowAsService</string>\n\
      <key>NSRequiredContext</key>\n\
      <dict>\n\
        <key>NSApplicationIdentifier</key>\n\
        <string>com.apple.finder</string>\n\
      </dict>\n\
      <key>NSSendFileTypes</key>\n\
      <array>\n\
        <string>public.item</string>\n\
      </array>\n\
    </dict>\n\
  </array>\n\
</dict>\n\
</plist>\n"
    )
}

/// Renders `Contents/document.wflow` invoking `<exe_path> --capture-path <file>...`
/// for all selected Finder items at once.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn render_quick_action_document_wflow(exe_path: &str) -> String {
    let quoted_exe = escape_posix_single_quoted(exe_path);
    let script = format!(
        "args=()\n\
for f in \"$@\"; do\n\
  args+=(--capture-path \"$f\")\n\
done\n\
if [ \"${{#args[@]}}\" -gt 0 ]; then\n\
  nohup {quoted_exe} \"${{args[@]}}\" >/dev/null 2>&1 </dev/null &\n\
fi\n"
    );
    let escaped_script = crate::autostart::escape_xml_text(&script);
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
<plist version=\"1.0\">\n\
<dict>\n\
  <key>AMApplicationBuild</key>\n\
  <string>523</string>\n\
  <key>AMApplicationVersion</key>\n\
  <string>2.10</string>\n\
  <key>AMDocumentVersion</key>\n\
  <string>2</string>\n\
  <key>actions</key>\n\
  <array>\n\
    <dict>\n\
      <key>action</key>\n\
      <dict>\n\
        <key>AMAccepts</key>\n\
        <dict>\n\
          <key>Container</key>\n\
          <string>List</string>\n\
          <key>Optional</key>\n\
          <true/>\n\
          <key>Types</key>\n\
          <array>\n\
            <string>com.apple.cocoa.path</string>\n\
          </array>\n\
        </dict>\n\
        <key>AMActionVersion</key>\n\
        <string>2.0.3</string>\n\
        <key>AMApplication</key>\n\
        <array>\n\
          <string>Automator</string>\n\
        </array>\n\
        <key>AMParameterProperties</key>\n\
        <dict>\n\
          <key>COMMAND_STRING</key>\n\
          <dict/>\n\
          <key>CheckedForUserDefaultShell</key>\n\
          <dict/>\n\
          <key>inputMethod</key>\n\
          <dict/>\n\
          <key>shell</key>\n\
          <dict/>\n\
          <key>source</key>\n\
          <dict/>\n\
        </dict>\n\
        <key>AMProvides</key>\n\
        <dict>\n\
          <key>Container</key>\n\
          <string>List</string>\n\
          <key>Types</key>\n\
          <array>\n\
            <string>com.apple.cocoa.path</string>\n\
          </array>\n\
        </dict>\n\
        <key>ActionBundlePath</key>\n\
        <string>/System/Library/Automator/Run Shell Script.action</string>\n\
        <key>ActionName</key>\n\
        <string>Run Shell Script</string>\n\
        <key>ActionParameters</key>\n\
        <dict>\n\
          <key>COMMAND_STRING</key>\n\
          <string>{escaped_script}</string>\n\
          <key>CheckedForUserDefaultShell</key>\n\
          <true/>\n\
          <key>inputMethod</key>\n\
          <integer>1</integer>\n\
          <key>shell</key>\n\
          <string>/bin/zsh</string>\n\
          <key>source</key>\n\
          <string></string>\n\
        </dict>\n\
        <key>BundleIdentifier</key>\n\
        <string>com.apple.RunShellScript</string>\n\
        <key>CFBundleVersion</key>\n\
        <string>2.0.3</string>\n\
        <key>CanShowSelectedItemsWhenRun</key>\n\
        <false/>\n\
        <key>CanShowWhenRun</key>\n\
        <false/>\n\
        <key>Category</key>\n\
        <array>\n\
          <string>AMCategoryUtilities</string>\n\
        </array>\n\
        <key>Class Name</key>\n\
        <string>RunShellScriptAction</string>\n\
        <key>InputUUID</key>\n\
        <string>79D1B901-6A6E-4D0E-A98F-42F9C98E1001</string>\n\
        <key>Keywords</key>\n\
        <array>\n\
          <string>Shell</string>\n\
          <string>Script</string>\n\
        </array>\n\
        <key>OutputUUID</key>\n\
        <string>79D1B901-6A6E-4D0E-A98F-42F9C98E1002</string>\n\
        <key>UUID</key>\n\
        <string>79D1B901-6A6E-4D0E-A98F-42F9C98E1003</string>\n\
      </dict>\n\
    </dict>\n\
  </array>\n\
  <key>connectors</key>\n\
  <dict/>\n\
  <key>workflowMetaData</key>\n\
  <dict>\n\
    <key>applicationBundleID</key>\n\
    <string>com.apple.finder</string>\n\
    <key>applicationBundleIDsByPath</key>\n\
    <dict>\n\
      <key>/System/Library/CoreServices/Finder.app</key>\n\
      <string>com.apple.finder</string>\n\
    </dict>\n\
    <key>applicationPath</key>\n\
    <string>/System/Library/CoreServices/Finder.app</string>\n\
    <key>applicationPaths</key>\n\
    <array>\n\
      <string>/System/Library/CoreServices/Finder.app</string>\n\
    </array>\n\
    <key>inputTypeIdentifier</key>\n\
    <string>com.apple.Automator.fileSystemObject</string>\n\
    <key>outputTypeIdentifier</key>\n\
    <string>com.apple.Automator.nothing</string>\n\
    <key>presentationMode</key>\n\
    <integer>15</integer>\n\
    <key>processesInput</key>\n\
    <integer>0</integer>\n\
    <key>serviceApplicationBundleID</key>\n\
    <string>com.apple.finder</string>\n\
    <key>serviceApplicationPath</key>\n\
    <string>/System/Library/CoreServices/Finder.app</string>\n\
    <key>serviceInputTypeIdentifier</key>\n\
    <string>com.apple.Automator.fileSystemObject</string>\n\
    <key>serviceOutputTypeIdentifier</key>\n\
    <string>com.apple.Automator.nothing</string>\n\
    <key>serviceProcessesInput</key>\n\
    <integer>0</integer>\n\
    <key>workflowTypeIdentifier</key>\n\
    <string>com.apple.Automator.servicesMenu</string>\n\
  </dict>\n\
</dict>\n\
</plist>\n"
    )
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn is_quick_action_installed(workflow_dir: &Path) -> bool {
    let contents = workflow_dir.join("Contents");
    contents.join("Info.plist").is_file() && contents.join("document.wflow").is_file()
}

#[cfg(any(target_os = "macos", test))]
fn install_quick_action_at(
    workflow_dir: &Path,
    exe_path: &Path,
    locale: Locale,
) -> Result<(), String> {
    let clean_exe = crate::autostart::validate_macos_bundle_exe(exe_path, "启用 Finder 快速操作")?;
    let contents = workflow_dir.join("Contents");
    let info_plist = render_quick_action_info_plist_for_locale(locale);
    let doc_wflow = render_quick_action_document_wflow(&clean_exe);
    crate::browser_bridge::atomic_write_text(
        &contents.join("Info.plist"),
        &info_plist,
        "Finder 快速操作 Info.plist",
    )?;
    crate::browser_bridge::atomic_write_text(
        &contents.join("document.wflow"),
        &doc_wflow,
        "Finder 快速操作工作流",
    )?;
    Ok(())
}

#[cfg(test)]
pub(crate) fn install_quick_action(workflow_dir: &Path, exe_path: &Path) -> Result<(), String> {
    install_quick_action_at(workflow_dir, exe_path, Locale::ZhCn)
}

/// Install Finder's Quick Action bundle for `locale` and remove bundles from other locales.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn install_quick_action_for_locale(
    home: &Path,
    exe_path: &Path,
    locale: Locale,
) -> Result<(), String> {
    let target = resolve_quick_action_dir_for_locale(home, locale);
    install_quick_action_at(&target, exe_path, locale)?;
    for other in Locale::ALL.iter().copied() {
        if other != locale {
            let stale = resolve_quick_action_dir_for_locale(home, other);
            remove_quick_action(&stale)?;
        }
    }
    Ok(())
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn remove_quick_action(workflow_dir: &Path) -> Result<(), String> {
    match fs::remove_dir_all(workflow_dir) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("无法移除 Finder 快速操作工作流：{error}")),
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::sync::{Arc, Mutex};
    use std::thread;

    use inflow_core::dto::{CaptureImageMeta, CaptureTextInput, CaptureUrlInput};
    use inflow_core::IwCore;
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{define_class, msg_send, AnyThread, DefinedClass, MainThreadMarker};
    use objc2_app_kit::{
        NSApplication, NSPasteboard, NSPasteboardTypeFileURL, NSPasteboardTypePNG,
        NSPasteboardTypeString, NSPasteboardTypeTIFF, NSPasteboardTypeURL,
    };
    use objc2_foundation::{NSArray, NSObject, NSObjectProtocol, NSString, NSURL};
    use tauri::{AppHandle, Manager, Runtime};

    use super::MACOS_SERVICE_SOURCE_APP;
    use crate::capture_ingress::{
        handle_image_ingress, handle_text_ingress, handle_url_ingress, image_failed_notice,
        CaptureIngressManager,
    };
    use crate::capture_overlay::CaptureOverlayManager;

    enum ServicePayload {
        Paths(Vec<String>),
        Png(Vec<u8>),
        Tiff(Vec<u8>),
        Url(String),
        Text(String),
    }

    pub(super) struct ServicesIvars {
        dispatch: Arc<dyn Fn(ServicePayload) + Send + Sync>,
    }

    define_class!(
        // SAFETY:
        // - `NSObject` has no special subclassing requirements.
        // - `InflowServicesProvider` does not implement `Drop`.
        #[unsafe(super(NSObject))]
        #[name = "InflowServicesProvider"]
        #[ivars = ServicesIvars]
        pub(super) struct InflowServicesProvider;

        unsafe impl NSObjectProtocol for InflowServicesProvider {}

        impl InflowServicesProvider {
            #[unsafe(method(captureFromService:userData:error:))]
            fn capture_from_service(
                &self,
                pboard: *const NSPasteboard,
                _user_data: *const NSString,
                _error: *mut *mut NSString,
            ) {
                if pboard.is_null() {
                    return;
                }
                // SAFETY: AppKit passes a live `NSPasteboard *` for the duration
                // of `captureFromService:userData:error:`.
                let pasteboard = unsafe { &*pboard };
                if let Some(payload) = extract_pasteboard_payload(pasteboard) {
                    (self.ivars().dispatch)(payload);
                }
            }
        }
    );

    impl InflowServicesProvider {
        fn new(dispatch: Arc<dyn Fn(ServicePayload) + Send + Sync>) -> Retained<Self> {
            let this = Self::alloc().set_ivars(ServicesIvars { dispatch });
            // SAFETY: Superclass is `NSObject`, whose zero-arg `init` returns
            // an initialized instance.
            unsafe { msg_send![super(this), init] }
        }
    }

    fn push_file_url_path(raw_url: &NSString, paths: &mut Vec<String>) {
        if let Some(ns_url) = NSURL::URLWithString(raw_url) {
            if ns_url.isFileURL() {
                let resolved = ns_url.filePathURL().unwrap_or(ns_url);
                if let Some(path) = resolved.path() {
                    let text = path.to_string();
                    if !text.trim().is_empty() {
                        paths.push(text);
                    }
                }
            }
        }
    }

    fn extract_file_paths(pasteboard: &NSPasteboard) -> Vec<String> {
        let file_url_type = unsafe { NSPasteboardTypeFileURL };
        let mut paths = Vec::new();
        if let Some(items) = pasteboard.pasteboardItems() {
            for item in items.iter() {
                if let Some(raw_url) = item.stringForType(file_url_type) {
                    push_file_url_path(&raw_url, &mut paths);
                }
            }
        }
        if paths.is_empty() {
            if let Some(raw_url) = pasteboard.stringForType(file_url_type) {
                push_file_url_path(&raw_url, &mut paths);
            }
        }
        if paths.is_empty() {
            #[allow(deprecated)]
            let filenames_type = unsafe { objc2_app_kit::NSFilenamesPboardType };
            if let Some(plist) = pasteboard.propertyListForType(filenames_type) {
                if let Ok(array) = plist.downcast::<NSArray>() {
                    for entry in array.iter() {
                        if let Ok(ns_path) = entry.downcast::<NSString>() {
                            let text = ns_path.to_string();
                            if !text.trim().is_empty() {
                                paths.push(text);
                            }
                        }
                    }
                }
            }
        }
        paths
    }

    fn extract_bounded_data(
        pasteboard: &NSPasteboard,
        data_type: &objc2_app_kit::NSPasteboardType,
    ) -> Option<Vec<u8>> {
        let data = pasteboard.dataForType(data_type)?;
        let len = data.length();
        if len == 0 || len > inflow_core::MAX_IMAGE_INPUT_BYTES {
            return None;
        }
        Some(data.to_vec())
    }

    fn extract_pasteboard_payload(pasteboard: &NSPasteboard) -> Option<ServicePayload> {
        let paths = extract_file_paths(pasteboard);
        if !paths.is_empty() {
            return Some(ServicePayload::Paths(paths));
        }

        let png_type = unsafe { NSPasteboardTypePNG };
        if let Some(bytes) = extract_bounded_data(pasteboard, png_type) {
            return Some(ServicePayload::Png(bytes));
        }

        let tiff_type = unsafe { NSPasteboardTypeTIFF };
        if let Some(bytes) = extract_bounded_data(pasteboard, tiff_type) {
            return Some(ServicePayload::Tiff(bytes));
        }

        let url_type = unsafe { NSPasteboardTypeURL };
        if let Some(raw_url) = pasteboard.stringForType(url_type) {
            let trimmed = raw_url.to_string().trim().to_owned();
            if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                return Some(ServicePayload::Url(trimmed));
            }
        }

        let text_type = unsafe { NSPasteboardTypeString };
        if let Some(raw_text) = pasteboard.stringForType(text_type) {
            let trimmed = raw_text.to_string().trim().to_owned();
            if !trimmed.is_empty() {
                return Some(ServicePayload::Text(trimmed));
            }
        }

        None
    }

    fn provider_as_any_object(provider: &InflowServicesProvider) -> &AnyObject {
        let ptr: *const InflowServicesProvider = provider;
        // SAFETY: `InflowServicesProvider` inherits `NSObject`, so its pointer
        // is a valid Objective-C object pointer for `&AnyObject`.
        unsafe { &*ptr.cast::<AnyObject>() }
    }

    /// Retains the macOS `NSServices` provider registered on `NSApplication` and
    /// detaches it cleanly on application exit.
    pub struct MacosServicesHandle {
        provider: Mutex<Option<Retained<InflowServicesProvider>>>,
    }

    /// Install the macOS `NSServices` handler without touching `NSApplicationDelegate`.
    pub fn install<R: Runtime>(app: &AppHandle<R>, core: Arc<IwCore>) -> MacosServicesHandle {
        let app_for_dispatch = app.clone();
        let core_for_dispatch = Arc::clone(&core);
        let dispatch: Arc<dyn Fn(ServicePayload) + Send + Sync> =
            Arc::new(move |payload| match payload {
                ServicePayload::Paths(paths) => {
                    if let Some(ingress) = app_for_dispatch.try_state::<CaptureIngressManager>() {
                        ingress.enqueue_paths(paths, MACOS_SERVICE_SOURCE_APP);
                    }
                }
                other => {
                    let app_bg = app_for_dispatch.clone();
                    let core_bg = Arc::clone(&core_for_dispatch);
                    let _ = thread::Builder::new()
                        .name("iw-macos-service".to_owned())
                        .spawn(move || match other {
                            ServicePayload::Paths(_) => {}
                            ServicePayload::Png(bytes) => {
                                let meta = CaptureImageMeta {
                                    source_app: Some(MACOS_SERVICE_SOURCE_APP.to_owned()),
                                    enqueue_parse: true,
                                    ..Default::default()
                                };
                                let _ = handle_image_ingress(&app_bg, &core_bg, meta, bytes);
                            }
                            ServicePayload::Tiff(bytes) => {
                                match inflow_core::transcode_tiff_to_png(&bytes) {
                                    Ok(png) => {
                                        let meta = CaptureImageMeta {
                                            source_app: Some(MACOS_SERVICE_SOURCE_APP.to_owned()),
                                            enqueue_parse: true,
                                            ..Default::default()
                                        };
                                        let _ = handle_image_ingress(&app_bg, &core_bg, meta, png);
                                    }
                                    Err(err) => {
                                        if let Some(overlay) =
                                            app_bg.try_state::<CaptureOverlayManager>()
                                        {
                                            overlay.notify_external_capture(
                                                &app_bg,
                                                image_failed_notice(
                                                    &err,
                                                    crate::locale::current_locale(&app_bg),
                                                ),
                                                false,
                                            );
                                        }
                                    }
                                }
                            }
                            ServicePayload::Url(url) => {
                                let input = CaptureUrlInput {
                                    url,
                                    source_app: Some(MACOS_SERVICE_SOURCE_APP.to_owned()),
                                    enqueue_fetch: true,
                                    ..Default::default()
                                };
                                let _ = handle_url_ingress(&app_bg, &core_bg, input);
                            }
                            ServicePayload::Text(text) => {
                                let input = CaptureTextInput {
                                    text,
                                    title: None,
                                    item_type: None,
                                    security_level: None,
                                    cloud_policy: None,
                                    source_app: Some(MACOS_SERVICE_SOURCE_APP.to_owned()),
                                    metadata: None,
                                };
                                let _ = handle_text_ingress(&app_bg, &core_bg, input);
                            }
                        });
                }
            });

        let provider = InflowServicesProvider::new(dispatch);
        if let Some(mtm) = MainThreadMarker::new() {
            unsafe {
                NSApplication::sharedApplication(mtm)
                    .setServicesProvider(Some(provider_as_any_object(&provider)));
            }
        } else {
            let provider_main = provider.clone();
            let _ = app.run_on_main_thread(move || {
                if let Some(mtm) = MainThreadMarker::new() {
                    unsafe {
                        NSApplication::sharedApplication(mtm)
                            .setServicesProvider(Some(provider_as_any_object(&provider_main)));
                    }
                }
            });
        }

        MacosServicesHandle {
            provider: Mutex::new(Some(provider)),
        }
    }

    impl MacosServicesHandle {
        /// Unregister the `NSServices` provider on application exit.
        pub fn shutdown(&self) {
            if let Ok(mut guard) = self.provider.lock() {
                if guard.take().is_some() {
                    if let Some(mtm) = MainThreadMarker::new() {
                        unsafe {
                            NSApplication::sharedApplication(mtm).setServicesProvider(None);
                        }
                    }
                }
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use std::sync::Arc;

    use inflow_core::IwCore;
    use tauri::{AppHandle, Runtime};

    /// No-op `NSServices` handle on non-macOS targets.
    pub struct MacosServicesHandle;

    /// Install stub on non-macOS targets.
    pub fn install<R: Runtime>(_app: &AppHandle<R>, _core: Arc<IwCore>) -> MacosServicesHandle {
        MacosServicesHandle
    }

    impl MacosServicesHandle {
        /// No-op cleanup on non-macOS targets.
        pub fn shutdown(&self) {}
    }
}

pub use self::imp::{install, MacosServicesHandle};

#[cfg(test)]
mod tests {
    use inflow_testkit::TempDataDir;

    use super::*;

    fn assert_valid_strings_file(name: &str, content: &str, required_keys: &[&str]) {
        assert!(
            !content.starts_with('\u{feff}'),
            "{name} must not start with UTF-8 BOM"
        );
        let mut seen_keys = std::collections::BTreeSet::new();
        for (idx, raw_line) in content.lines().enumerate() {
            let line = raw_line.trim();
            if line.is_empty() {
                continue;
            }
            let body = line.strip_suffix(';').unwrap_or_else(|| {
                panic!("{name}:{}: missing trailing semicolon: {line}", idx + 1)
            });
            let (raw_key, raw_val) = body
                .split_once('=')
                .unwrap_or_else(|| panic!("{name}:{}: expected key = value: {line}", idx + 1));
            let key = raw_key
                .trim()
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .unwrap_or_else(|| panic!("{name}:{}: key must be quoted: {line}", idx + 1));
            let val = raw_val
                .trim()
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .unwrap_or_else(|| panic!("{name}:{}: value must be quoted: {line}", idx + 1));
            assert!(
                !val.contains('"'),
                "{name}:{}: unescaped ASCII quote in value: {line}",
                idx + 1
            );
            assert!(
                !val.trim().is_empty(),
                "{name}:{}: empty value for key {key}",
                idx + 1
            );
            assert!(
                seen_keys.insert(key),
                "{name}:{}: duplicate key {key}",
                idx + 1
            );
        }
        let expected: std::collections::BTreeSet<&str> = required_keys.iter().copied().collect();
        assert_eq!(seen_keys, expected, "{name} key set mismatch");
    }

    #[test]
    fn info_plist_declares_ns_services_contract() {
        let plist = include_str!("../Info.plist");
        for expected in [
            "<key>CFBundleDevelopmentRegion</key>",
            "<string>en</string>",
            "<key>LSHasLocalizedDisplayName</key>",
            "<true/>",
            "<key>CFBundleLocalizations</key>",
            "<string>zh-Hans</string>",
            "<key>NSServices</key>",
            "<key>NSMenuItem</key>",
            "<string>Save to inflow</string>",
            "<key>NSMessage</key>",
            "<string>captureFromService</string>",
            "<key>NSPortName</key>",
            "<string>inflow</string>",
            "<string>public.file-url</string>",
            "<string>NSFilenamesPboardType</string>",
            "<string>public.utf8-plain-text</string>",
            "<string>public.url</string>",
            "<string>public.png</string>",
            "<string>public.tiff</string>",
        ] {
            assert!(plist.contains(expected), "Info.plist missing: {expected}");
        }
        assert!(
            !plist.contains("添加到信息流"),
            "Info.plist default NSMenuItem should be English 'Save to inflow'"
        );
        assert_eq!(
            plist.matches("<dict>").count(),
            plist.matches("</dict>").count()
        );
        assert_eq!(
            plist.matches("<array>").count(),
            plist.matches("</array>").count()
        );

        let info_plist_keys = [
            "CFBundleDisplayName",
            "NSDesktopFolderUsageDescription",
            "NSDocumentsFolderUsageDescription",
            "NSDownloadsFolderUsageDescription",
            "NSRemovableVolumesUsageDescription",
            "NSNetworkVolumesUsageDescription",
        ];
        assert_valid_strings_file(
            "en.lproj/InfoPlist.strings",
            include_str!("../resources/en.lproj/InfoPlist.strings"),
            &info_plist_keys,
        );
        assert_valid_strings_file(
            "zh-Hans.lproj/InfoPlist.strings",
            include_str!("../resources/zh-Hans.lproj/InfoPlist.strings"),
            &info_plist_keys,
        );
        assert_valid_strings_file(
            "en.lproj/ServicesMenu.strings",
            include_str!("../resources/en.lproj/ServicesMenu.strings"),
            &["Save to inflow"],
        );
        let zh_services = include_str!("../resources/zh-Hans.lproj/ServicesMenu.strings");
        assert_valid_strings_file(
            "zh-Hans.lproj/ServicesMenu.strings",
            zh_services,
            &["Save to inflow"],
        );
        assert!(zh_services.contains(r#""Save to inflow" = "添加到信息流";"#));

        let mac_conf: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.macos.conf.json"))
                .expect("valid tauri.macos.conf.json");
        assert_eq!(
            mac_conf["bundle"]["resources"]["resources/en.lproj"],
            "en.lproj"
        );
        assert_eq!(
            mac_conf["bundle"]["resources"]["resources/zh-Hans.lproj"],
            "zh-Hans.lproj"
        );

        let win_conf: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.windows.conf.json"))
                .expect("valid tauri.windows.conf.json");
        assert_eq!(
            win_conf["bundle"]["windows"]["nsis"]["languages"],
            serde_json::json!(["English", "SimpChinese"])
        );
        assert_eq!(
            win_conf["bundle"]["windows"]["nsis"]["displayLanguageSelector"],
            false
        );
        assert_eq!(win_conf["bundle"]["windows"]["wix"]["language"], "en-US");
    }

    #[test]
    fn quick_action_workflow_renders_escaped_xml_and_lifecycle() {
        let info = render_quick_action_info_plist();
        assert!(info.contains(QUICK_ACTION_BUNDLE_ID));
        assert!(info.contains("runWorkflowAsService"));
        assert!(info.contains("com.apple.finder"));
        assert_eq!(
            info.matches("<dict>").count(),
            info.matches("</dict>").count()
        );

        let wflow = render_quick_action_document_wflow(
            "/Applications/Bob's & Co/InfoWorld.app/Contents/MacOS/inflow-desktop",
        );
        assert!(wflow.contains("com.apple.RunShellScript"));
        assert!(wflow.contains("--capture-path"));
        assert!(wflow.contains("nohup "));
        assert!(!wflow.contains("\n  exec "));
        assert!(wflow.contains("Bob&apos;\\&apos;&apos;s &amp; Co"));
        assert_eq!(
            wflow.matches("<dict>").count(),
            wflow.matches("</dict>").count()
        );

        let dir = TempDataDir::new();
        let workflow_dir = resolve_quick_action_dir(dir.path());
        assert!(!is_quick_action_installed(&workflow_dir));

        assert!(install_quick_action(
            &workflow_dir,
            Path::new("/Volumes/InfoWorld/InfoWorld.app/Contents/MacOS/inflow-desktop"),
        )
        .is_err());
        assert!(install_quick_action(
            &workflow_dir,
            Path::new("/private/var/folders/x/AppTranslocation/abc/d/InfoWorld.app/Contents/MacOS/inflow-desktop"),
        )
        .is_err());

        install_quick_action(
            &workflow_dir,
            Path::new("/Applications/InfoWorld.app/Contents/MacOS/inflow-desktop"),
        )
        .expect("install quick action");
        assert!(is_quick_action_installed(&workflow_dir));

        remove_quick_action(&workflow_dir).expect("remove quick action");
        assert!(!is_quick_action_installed(&workflow_dir));
        remove_quick_action(&workflow_dir).expect("idempotent remove");
    }
}
