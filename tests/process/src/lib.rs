//! Process supervision and observable results for either placement.
#![deny(clippy::missing_docs_in_private_items)]

use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

/// Bound each wait for startup, delivery or shutdown.
pub const TIMEOUT: Duration = Duration::from_secs(10);

/// Reap even partially started deployments on assertion failures.
pub struct Process(Child);

impl Process {
    /// Let the server choose its own free port before starting either member.
    pub fn start_server(binary: &str, args: &[&str]) -> (Process, String) {
        let mut server = Process::start(binary, args);
        let mut output = BufReader::new(server.0.stdout.take().unwrap());
        let (ready, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut line = String::new();
            output.read_line(&mut line).unwrap();
            let _ = ready.send((line, output.into_inner()));
        });
        let (line, pipe) = receiver.recv_timeout(TIMEOUT).unwrap();
        server.0.stdout = Some(pipe);
        let address = line.trim().strip_prefix("listening ").unwrap().to_owned();
        (server, address)
    }

    /// Capture each program's short, finite transcript separately.
    pub fn start(binary: &str, args: &[&str]) -> Self {
        Self(
            Command::new(binary)
                .args(args)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        )
    }

    /// Check termination before collecting output so a protocol stall cannot hang the test.
    pub fn finish(self, success: bool) -> String {
        let output = self.output();
        assert_eq!(output.status.success(), success, "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    /// Retain diagnostics and exit codes for failure tests.
    pub fn output(mut self) -> std::process::Output {
        use std::io::Read;
        let start = Instant::now();
        let status = loop {
            if let Some(status) = self.0.try_wait().unwrap() {
                break status;
            }
            assert!(
                start.elapsed() < TIMEOUT,
                "deployment process did not terminate"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        self.0
            .stdout
            .take()
            .unwrap()
            .read_to_end(&mut stdout)
            .unwrap();
        self.0
            .stderr
            .take()
            .unwrap()
            .read_to_end(&mut stderr)
            .unwrap();
        std::process::Output {
            status,
            stdout,
            stderr,
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
