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

/// Unsupported runtime options must fail before any reactor produces output.
#[test]
fn generated_rejects_unsupported_options() {
    for args in [
        &["--timeout", "500ms"][..],
        &["--fast-forward"],
        &["--reaction-graph"],
        &["--telemetry-period-ms", "100"],
        &["--telemetry-run-id", "0123456789abcdef0123456789abcdef"],
    ] {
        let result = Process::start(env!("CARGO_BIN_EXE_test-local"), args).output();
        assert!(!result.status.success(), "{args:?}");
        assert!(String::from_utf8_lossy(&result.stderr).contains(args[0]));
        assert!(!String::from_utf8_lossy(&result.stdout).contains("sink received"));
    }
}
