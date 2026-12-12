//! Opt-in end-to-end check that the built-in ONNX model really runs on the
//! DirectML GPU.
//!
//! Hardware, the downloaded model files and a DirectML runtime newer than the
//! Windows inbox copy are not available on every machine, so the default test
//! run skips these checks. Enable them explicitly:
//!
//! ```text
//! $env:INFOWORLD_GPU_TEST = "1"
//! $env:INFOWORLD_GPU_MODEL_DIR = "<data>\models\embeddings\bge-m3"
//! cargo test -p inflow-rag --test gpu_embedding -- --nocapture
//! ```
//!
//! The parent test stages the newer `DirectML.dll` next to its own test
//! executable and re-executes that binary. Windows resolves the DirectML import
//! before `main` and always prefers the application directory over `System32`
//! (only the former can override the inbox runtime), so a fresh child process is
//! required; the staged file lives in the cargo build output, never in the
//! source tree.

#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use inflow_rag::builtin::catalog::model;
use inflow_rag::builtin::provider::BuiltinOnnxEmbedding;
use inflow_rag::contracts::EmbeddingProvider;
use inflow_rag::settings::EmbeddingDevice;
use inflow_storage::vectors::Embedder;

const CHILD_ENV: &str = "INFOWORLD_GPU_CHILD";
const MODEL_ENV: &str = "INFOWORLD_GPU_MODEL_DIR";
const DIRECTML_ENV: &str = "INFOWORLD_DIRECTML_DIR";

/// A directory that holds a DirectML runtime newer than the inbox copy.
fn directml_directory() -> Option<PathBuf> {
    if let Some(directory) = std::env::var_os(DIRECTML_ENV) {
        let directory = PathBuf::from(directory);
        return directory
            .join("DirectML.dll")
            .is_file()
            .then_some(directory);
    }
    // The ONNX Runtime build script caches the runtime it was linked against
    // here (`x86_64-pc-windows-msvc/<sha256>/DirectML.dll`).
    let root = PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
        .join("ort.pyke.io")
        .join("dfbin")
        .join("x86_64-pc-windows-msvc");
    std::fs::read_dir(root)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .find(|path| path.join("DirectML.dll").is_file())
}

/// The downloaded model directory, when the caller supplied one.
fn model_directory() -> Option<PathBuf> {
    let directory = PathBuf::from(std::env::var_os(MODEL_ENV)?);
    directory
        .join("onnx/model_int8.onnx")
        .is_file()
        .then_some(directory)
}

#[test]
fn directml_gpu_session_is_used_for_the_built_in_model() {
    // The child is scheduled explicitly below and must not re-spawn itself.
    if std::env::var_os(CHILD_ENV).is_some() {
        return;
    }
    if std::env::var("INFOWORLD_GPU_TEST").as_deref() != Ok("1") {
        eprintln!("skipped: set INFOWORLD_GPU_TEST=1 to run the DirectML GPU check");
        return;
    }
    let Some(model_directory) = model_directory() else {
        eprintln!("skipped: set {MODEL_ENV} to a downloaded built-in model directory");
        return;
    };
    let Some(directml) = directml_directory() else {
        eprintln!(
            "skipped: no DirectML runtime found; set {DIRECTML_ENV} or build the ort DirectML distribution"
        );
        return;
    };

    // The application directory wins over `System32`, while `PATH` does not:
    // the child must see the newer runtime next to its own executable. The
    // destination is the cargo build output that owns this test binary, never
    // the source tree.
    let executable = std::env::current_exe().expect("the test executable");
    let executable_dir = executable.parent().expect("the test directory");
    let staged = executable_dir.join("DirectML.dll");
    if !staged.is_file() {
        std::fs::copy(directml.join("DirectML.dll"), &staged)
            .expect("stage DirectML.dll next to the test executable");
    }

    let mut search = vec![executable_dir.to_path_buf()];
    search.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    let search = std::env::join_paths(search).expect("a valid DLL search path");
    let output = Command::new(&executable)
        .args(["gpu_child_embedding", "--exact", "--nocapture"])
        .env(CHILD_ENV, "1")
        .env(MODEL_ENV, &model_directory)
        .env("PATH", search)
        .output()
        .expect("spawn the GPU child");
    assert!(
        output.status.success(),
        "the DirectML child failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    println!("{}", String::from_utf8_lossy(&output.stdout));
}

#[test]
fn gpu_child_embedding() {
    if std::env::var_os(CHILD_ENV).is_none() {
        return;
    }
    let directory = PathBuf::from(std::env::var_os(MODEL_ENV).expect("the model directory"));
    assert_model_files(&directory);

    let spec = model("bge-m3").expect("the bge-m3 catalog entry");
    let provider = BuiltinOnnxEmbedding::new(spec, directory, EmbeddingDevice::Auto);
    assert!(provider.available(), "the model directory must be complete");

    let texts: Vec<String> = (0..8)
        .map(|index| {
            format!("信息管家向量模型 GPU 加速验证文本 {index}，包含中英文 mixed content。")
        })
        .collect();
    let warmup = provider.embed(&texts).expect("the first GPU batch");
    assert_eq!(warmup.len(), texts.len());
    assert_eq!(warmup[0].len(), spec.dimensions as usize);

    let report = provider
        .device_report()
        .expect("the built-in device report");
    println!("device report: {report:?}");
    assert_eq!(report.requested, "auto");
    assert_eq!(
        report.active,
        Some("gpu"),
        "DirectML was not used: {report:?}"
    );
    assert!(report.detail.is_none(), "unexpected fallback: {report:?}");

    let start = Instant::now();
    let vectors = provider.embed(&texts).expect("a warm GPU batch");
    let elapsed = start.elapsed();
    println!(
        "DirectML batch: {} vectors in {:.1} ms ({:.1} ms/text)",
        vectors.len(),
        elapsed.as_secs_f64() * 1000.0,
        elapsed.as_secs_f64() * 1000.0 / texts.len() as f64
    );
    assert_eq!(vectors.len(), texts.len());
}

fn assert_model_files(directory: &Path) {
    for file in [
        "onnx/model_int8.onnx",
        "config.json",
        "tokenizer.json",
        "tokenizer_config.json",
        "special_tokens_map.json",
    ] {
        assert!(
            directory.join(file).is_file(),
            "missing model file: {}",
            directory.join(file).display()
        );
    }
}
