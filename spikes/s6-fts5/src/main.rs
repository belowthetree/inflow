//! Prints the complete S6 report as Markdown.
//!
//! ```text
//! cargo run --release            # 20 timing repetitions
//! cargo run --release -- 40      # more repetitions
//! ```

use spike_s6_fts5::{bench, report};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let repetitions = match std::env::args().nth(1) {
        Some(raw) => raw.parse::<usize>()?,
        None => 20,
    };
    let data = bench::run(&spike_s6_fts5::repo_root(), repetitions)?;
    println!("# S6 FTS5 对比报告\n");
    println!("{}", report::markdown(&data));
    Ok(())
}
