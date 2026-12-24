//! Compares worker limits through the executable's public entry point.
#![deny(clippy::missing_docs_in_private_items)]

use std::{
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

/// Runs the example with a bound on deployment completion.
fn trace(worker_limit: &str) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_parallel-fanout"))
        .arg(worker_limit)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() >= Duration::from_secs(10) {
            let _ = child.kill();
            let output = child.wait_with_output().unwrap();
            panic!("example did not stop with worker limit {worker_limit}: {output:?}");
        }
        thread::sleep(Duration::from_millis(10));
    }
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

/// Two workers reuse the same journals across two batches for four ready reactions.
/// All widths preserve output tags, checksums, and graceful shutdown.
#[test]
fn worker_limits_preserve_the_same_trace() {
    let expected = concat!(
        "checksum 10547285032 at 0 ms:0\n",
        "checksum 757085128 at 1 ms:0\n",
        "checksum 4300482432 at 2 ms:0\n",
        "joined fanout: Graceful\n",
    );
    for worker_limit in ["1", "2", "4"] {
        assert_eq!(trace(worker_limit), expected, "worker limit {worker_limit}");
    }
}
