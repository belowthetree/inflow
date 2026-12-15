//! Build script for `inflow-rag`.
//!
//! On macOS, `ort-sys`'s prebuilt static `libonnxruntime` contains Objective-C++
//! `@available(...)` checks (CoreML provider detection) that reference Clang's
//! `___isPlatformVersionAtLeast` runtime builtin. Because `rustc` invokes the
//! Apple linker with `-nodefaultlibs`, that symbol is omitted in release/LTO
//! binaries unless `libclang_rt.osx.a` is linked explicitly.

use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }

    for var in ["CC", "DEVELOPER_DIR", "SDKROOT"] {
        println!("cargo:rerun-if-env-changed={var}");
    }

    let clang_candidates = [
        env::var("CC").ok().filter(|value| !value.trim().is_empty()),
        Some("clang".to_owned()),
        Some("/usr/bin/clang".to_owned()),
    ];

    let mut last_error = String::new();
    for candidate in clang_candidates.into_iter().flatten() {
        match Command::new(&candidate)
            .arg("--print-resource-dir")
            .output()
        {
            Ok(output) if output.status.success() => {
                let resource_dir = String::from_utf8_lossy(&output.stdout).trim().to_owned();
                if resource_dir.is_empty() {
                    last_error =
                        format!("`{candidate} --print-resource-dir` returned empty output");
                    continue;
                }
                let darwin_dir = PathBuf::from(&resource_dir).join("lib").join("darwin");
                let clang_rt = darwin_dir.join("libclang_rt.osx.a");
                if clang_rt.is_file() {
                    println!("cargo:rustc-link-search=native={}", darwin_dir.display());
                    println!("cargo:rustc-link-lib=static=clang_rt.osx");
                    return;
                }
                last_error = format!("`{}` does not exist", clang_rt.display());
            }
            Ok(output) => {
                let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
                last_error = format!(
                    "`{candidate} --print-resource-dir` exited with {}: {stderr}",
                    output.status
                );
            }
            Err(err) => {
                last_error = format!("failed to invoke `{candidate} --print-resource-dir`: {err}");
            }
        }
    }

    panic!(
        "failed to locate macOS libclang_rt.osx.a required for ONNX Runtime linking: {last_error}"
    );
}
