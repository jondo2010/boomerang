//! Execute the fanout topology through its actual generated applications and native workers.

mod common;

use deployment_process::Process;
use std::time::{Duration, Instant};

/// All local workers must pace their output and join after graceful shutdown.
#[test]
fn routes_paced_values_and_joins_all_enclaves() {
    let start = Instant::now();
    let output = Process::start(env!("CARGO_BIN_EXE_test-local"), &[]).finish(true);
    common::check_output(
        &output,
        &[
            "explicit/host/audit",
            "explicit/host/second",
            "explicit/host/sink",
            "explicit/host/source",
        ],
    );
    assert!(
        start.elapsed() >= Duration::from_secs(1),
        "native pacing was absent"
    );
}

/// Compare logical tags and total effects without local or network transport.
#[test]
fn shared_enclave_preserves_tags() {
    let output = Process::start(env!("CARGO_BIN_EXE_test-shared"), &[]).finish(true);
    common::check_output(&output, &["implicit/host"]);
}
