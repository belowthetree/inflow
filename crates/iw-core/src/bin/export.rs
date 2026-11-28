//! Regenerate the desktop TypeScript bindings without running tests.

use std::path::PathBuf;

fn main() -> Result<(), ts_rs::ExportError> {
    let mut arguments = std::env::args_os().skip(1);
    let output = arguments.next().map(PathBuf::from);
    if arguments.next().is_some() {
        eprintln!("usage: cargo run -p iw-core --bin export -- [output-directory]");
        std::process::exit(2);
    }

    let files = match output {
        Some(directory) => iw_core::export::export_bindings_to(&directory)?,
        None => iw_core::export::export_bindings()?,
    };
    println!("exported {} TypeScript binding file(s)", files.len());
    Ok(())
}
