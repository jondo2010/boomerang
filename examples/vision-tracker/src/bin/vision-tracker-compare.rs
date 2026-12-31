//! Analyze a freshness experiment without starting the tracker.
use clap::Parser;
use std::{path::PathBuf, process::ExitCode, time::Duration};
use vision_tracker::compare_freshness;

/// Compare two executions of the same tracker scenario.
#[derive(Parser)]
struct Options {
    /// Trusted execution with the original settings.
    reference: PathBuf,
    /// Execution with one explicit freshness override.
    candidate: PathBuf,
    /// Required candidate freshness limit in milliseconds.
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
    expect_freshness_budget_ms: u64,
}

fn main() -> ExitCode {
    let options = Options::parse();
    match compare_freshness(
        options.reference,
        options.candidate,
        Duration::from_millis(options.expect_freshness_budget_ms),
    ) {
        Ok(report) => {
            println!("{report}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error:#}");
            ExitCode::from(2)
        }
    }
}
