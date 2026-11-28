//! `cargo run --bin export` — regenerate `generated/` without running the tests.
//!
//! Both entry points call the same function, so `cargo test` and `cargo run`
//! cannot drift apart:
//!
//! ```text
//! cargo run --bin export
//! cargo test
//! ```

fn main() -> Result<(), ts_rs::ExportError> {
    let files = s7_ts_rs::export_bindings()?;
    println!(
        "exported {} file(s) to {}",
        files.len(),
        s7_ts_rs::GENERATED_DIR
    );
    for file in files {
        println!("  {file}");
    }
    Ok(())
}
