//! Run the example with successful output and two terminal failure scenarios.

use std::{
    io::Read,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

/// Owns the application process until it exits or the test fails.
struct Process {
    /// Child process that requires cleanup if an assertion fails.
    child: Child,
}

impl Drop for Process {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Check the feedback trace and bounded failure exits through the public interfaces.
#[test]
fn cosimulation_exchanges_inputs_and_outputs_and_stops_on_failure() {
    for mode in ["success", "effect-failure", "clock-failure"] {
        let child = Command::new(env!("CARGO_BIN_EXE_cosimulation"))
            .env("BOOMERANG_COSIMULATION_MODE", mode)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("cosimulation starts");
        let mut process = Process { child };
        let deadline = Instant::now() + Duration::from_secs(20);
        let status = loop {
            if let Some(status) = process.child.try_wait().unwrap() {
                break status;
            }
            assert!(
                Instant::now() < deadline,
                "{mode} exceeded the process deadline"
            );
            std::thread::park_timeout(Duration::from_millis(5));
        };
        let mut output = String::new();
        process
            .child
            .stdout
            .take()
            .unwrap()
            .read_to_string(&mut output)
            .unwrap();
        process
            .child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut output)
            .unwrap();
        assert_eq!(status.success(), mode == "success", "{mode}: {output}");
        if mode == "success" {
            let expected = "acquired 10 ms -> logical 11 ms\n\
             closed 11 ms: 2 commands, position 2\n\
             acquired 20 ms -> logical 21 ms\n\
             closed 21 ms: 2 commands, position 4\n\
             acquired 30 ms -> logical 31 ms\n\
             closed 31 ms: 0 commands, position 4";
            assert!(output.contains(expected), "{mode}: {output}");
        } else {
            let reason = if mode == "effect-failure" {
                "Failed(Effect)"
            } else {
                "Failed(Timing)"
            };
            assert!(output.contains(reason), "{mode}: {output}");
            assert!(!output.contains("closed "), "{mode}: {output}");
        }
    }
}
