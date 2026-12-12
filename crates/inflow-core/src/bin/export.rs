//! Regenerate the desktop TypeScript bindings or the core data fixtures
//! without running tests.

use std::path::Path;

fn main() -> Result<(), ts_rs::ExportError> {
    let mut arguments = std::env::args_os().skip(1);
    let first = arguments.next();
    let second = arguments.next();
    if arguments.next().is_some() {
        usage();
    }

    match (first, second) {
        (None, None) => {
            let files = inflow_core::export::export_bindings()?;
            println!("exported {} TypeScript binding file(s)", files.len());
        }
        (Some(flag), Some(directory)) if is_fixtures_flag(&flag) => {
            let files = inflow_core::export::export_fixtures_to(Path::new(&directory))?;
            println!("exported {} core data fixture file(s)", files.len());
        }
        (Some(directory), None) if !is_fixtures_flag(&directory) => {
            let files = inflow_core::export::export_bindings_to(Path::new(&directory))?;
            println!("exported {} TypeScript binding file(s)", files.len());
        }
        _ => usage(),
    }
    Ok(())
}

fn is_fixtures_flag(value: &std::ffi::OsStr) -> bool {
    value.to_str() == Some("--fixtures")
}

fn usage() -> ! {
    eprintln!(
        "usage: cargo run -p inflow-core --bin export -- [output-directory]\n       \
         cargo run -p inflow-core --bin export -- --fixtures <directory>"
    );
    std::process::exit(2);
}
