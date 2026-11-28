//! One-off probe: which apartment/initialisation makes `StorageFile` work.
//!
//! `cargo test` uses the in-memory `InMemoryRandomAccessStream` route, so this
//! binary is not part of the acceptance run. It exists because the spike found
//! `StorageFile.GetFileFromPathAsync` returning `E_ACCESSDENIED` (0x80070005) for
//! *every* path — including `C:\Windows\win.ini` — while the existing Python
//! `winsdk` adapter reads the same file successfully in the same session.
//!
//! The probe runs the same call three ways to separate "the API is blocked for
//! this process" from "the apartment choice is wrong":
//!
//! 1. MTA thread (`RoInitialize(RO_INIT_MULTITHREADED)`),
//! 2. STA thread (`RoInitialize(RO_INIT_SINGLETHREADED)`),
//! 3. no explicit `RoInitialize` at all.
//!
//! Run: `cargo run --example probe_storage`.

use windows::core::HSTRING;
use windows::Storage::StorageFile;
use windows::Win32::System::WinRT::RO_INIT_TYPE;
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED, RO_INIT_SINGLETHREADED};

fn probe(label: &str, path: &str) {
    let result = StorageFile::GetFileFromPathAsync(&HSTRING::from(path))
        .and_then(|operation| operation.join());
    match result {
        Ok(file) => {
            let name = file
                .Name()
                .map_or_else(|_| String::from("<no name>"), |name| name.to_string());
            println!("{label:<24} OK   {name}");
        }
        Err(err) => println!("{label:<24} ERR  {err}"),
    }
}

fn on_thread(label: &'static str, init: Option<RO_INIT_TYPE>, path: String) {
    let handle = std::thread::spawn(move || {
        let init_result = init.map(|kind| {
            // SAFETY: no preconditions beyond per-thread semantics.
            unsafe { RoInitialize(kind) }
        });
        let init_result = match init_result {
            None => String::from("skipped"),
            Some(Ok(())) => String::from("S_OK"),
            Some(Err(err)) => format!("ERR {err}"),
        };
        println!("--- {label}: RoInitialize = {init_result}");
        probe(label, &path);
    });
    handle.join().expect("probe thread panicked");
}

fn main() {
    let path = format!("{}\\fixtures\\zh_text.png", env!("CARGO_MANIFEST_DIR"));
    println!("probing {path}");

    on_thread("mta", Some(RO_INIT_MULTITHREADED), path.clone());
    on_thread("sta", Some(RO_INIT_SINGLETHREADED), path.clone());
    on_thread("no-init", None, path.clone());

    // Same call from the main thread after MTA, for completeness.
    // SAFETY: no preconditions.
    let main_init = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
    println!("--- main: RoInitialize = {main_init:?}");
    probe("main-mta", &path);
}
