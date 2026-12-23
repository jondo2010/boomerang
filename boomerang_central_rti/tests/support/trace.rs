use std::sync::{Arc, Mutex};
#[derive(Clone, Default)]
struct TraceOutput(Arc<Mutex<Vec<u8>>>);

struct TraceWriter(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for TraceWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for TraceOutput {
    type Writer = TraceWriter;

    fn make_writer(&'a self) -> Self::Writer {
        TraceWriter(self.0.clone())
    }
}

/// Capture the formatter's bytes, including events from runtime-owned worker threads.
pub(super) fn capture_coordination<T>(run: impl FnOnce() -> T) -> (T, Vec<serde_json::Value>) {
    let output = TraceOutput::default();
    let subscriber = tracing_subscriber::fmt()
        .json()
        .without_time()
        .with_writer(output.clone())
        .with_env_filter("boomerang::coordination=debug")
        .finish();
    let result = tracing::subscriber::with_default(subscriber, run);
    let bytes = output.0.lock().unwrap();
    let events = std::str::from_utf8(&bytes)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    (result, events)
}

/// Isolate callsite caching from parallel tests with different tracing dispatchers.
pub(super) fn run_trace_test() -> bool {
    if cfg!(miri) || std::env::var_os("BOOMERANG_RTI_TRACE_CHILD").is_some() {
        return true;
    }
    let thread = std::thread::current();
    let test = thread.name().expect("libtest thread name");
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test])
        .env("BOOMERANG_RTI_TRACE_CHILD", "1")
        .status()
        .expect("RTI trace child starts");
    assert!(status.success(), "RTI trace child failed: {status}");
    false
}
