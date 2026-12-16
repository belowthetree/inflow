//! Tauri build script.
//!
//! The release installer carries real native inputs staged by
//! `scripts/prepare-tauri-bundle.mjs` (delegating to `prepare-tauri-bundle.ps1`
//! on Windows): the `inflow` CLI/MCP sidecar, the optional `whisper-cli`
//! sidecar and `pdfium.dll` / `libpdfium.dylib`.
//! Tauri validates and copies `bundle.externalBin`/`bundle.resources` on every
//! profile, which would make `cargo test`/`cargo build` fail on a checkout that
//! has not built an installer yet. Debug/test builds therefore omit those two
//! fields when the staged payload is incomplete; release builds always validate
//! the real installer inputs, so a shipped bundle can never silently lose them.

use std::path::Path;

/// All bundle inputs Tauri expects for the current target, per §16.
fn bundle_inputs_are_staged() -> bool {
    let target = std::env::var("TARGET").unwrap_or_default();
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let mut required: Vec<String> = match target_os.as_str() {
        "windows" => vec![
            format!("binaries/inflow-{target}.exe"),
            format!("binaries/whisper-cli-{target}.exe"),
            "binaries/pdfium.dll".to_owned(),
            "binaries/DirectML.dll".to_owned(),
        ],
        "macos" => vec![
            format!("binaries/inflow-{target}"),
            format!("binaries/whisper-cli-{target}"),
            "binaries/libpdfium.dylib".to_owned(),
        ],
        _ => vec![
            format!("binaries/inflow-{target}"),
            format!("binaries/whisper-cli-{target}"),
            "binaries/libpdfium.so".to_owned(),
        ],
    };
    if matches!(target_os.as_str(), "windows" | "macos") {
        required.push("binaries/browser-clipper/manifest.json".to_owned());
    }
    required
        .iter()
        .all(|candidate| Path::new(candidate).is_file())
}

fn main() {
    println!("cargo:rerun-if-changed=binaries");
    println!("cargo:rerun-if-changed=binaries/browser-clipper");
    println!("cargo:rerun-if-changed=binaries/browser-clipper/manifest.json");
    for locale_path in [
        "binaries/browser-clipper/_locales",
        "binaries/browser-clipper/_locales/en/messages.json",
        "binaries/browser-clipper/_locales/zh_CN/messages.json",
        "binaries/browser-clipper/_locales/zh_TW/messages.json",
        "binaries/browser-clipper/_locales/zh_HK/messages.json",
        "resources",
        "resources/en.lproj",
        "resources/en.lproj/InfoPlist.strings",
        "resources/en.lproj/ServicesMenu.strings",
        "resources/zh-Hans.lproj",
        "resources/zh-Hans.lproj/InfoPlist.strings",
        "resources/zh-Hans.lproj/ServicesMenu.strings",
    ] {
        println!("cargo:rerun-if-changed={locale_path}");
    }
    // The Windows resource (icon) is compiled by tauri-build from `icons/`;
    // watch each icon file explicitly (not just the directory) because
    // overwriting a file in place on NTFS may not bump the directory mtime.
    for icon in [
        "icons",
        "icons/icon.ico",
        "icons/icon.icns",
        "icons/tray-macos-template.png",
        "icons/32x32.png",
        "icons/128x128.png",
        "icons/128x128@2x.png",
        "icons/icon.png",
        "Info.plist",
        "tauri.windows.conf.json",
        "tauri.macos.conf.json",
    ] {
        println!("cargo:rerun-if-changed={icon}");
    }

    // The installer payload is a release-time concern. Unit tests and the
    // development shell must stay runnable on a clean checkout, where the
    // generated sidecar/DLL files do not exist yet.
    let release = std::env::var("PROFILE").as_deref() == Ok("release");
    if !release && !bundle_inputs_are_staged() {
        std::env::set_var(
            "TAURI_CONFIG",
            r#"{"bundle":{"externalBin":null,"resources":null}}"#,
        );
    }

    tauri_build::build()
}
