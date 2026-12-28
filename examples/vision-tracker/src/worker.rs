//! A reactor owns the stop handle and joins its worker on drop.
use std::thread;

pub type OpenDevice<T> = Box<dyn FnOnce() -> anyhow::Result<Device<T>> + Send>;

/// The reactor keeps the stop handle while its worker owns the blocking operation.
pub struct Device<T> {
    pub operation: T,
    pub stop: Box<dyn FnOnce() + Send>,
}

/// Drop queue senders before this guard. The host closes the inbox before it drops states.
pub struct Worker {
    stop: Option<Box<dyn FnOnce() + Send>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Worker {
    pub fn start(
        stop: impl FnOnce() + Send + 'static,
        work: impl FnOnce() + Send + 'static,
    ) -> Self {
        Self {
            stop: Some(Box::new(stop)),
            thread: Some(thread::spawn(work)),
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.take().unwrap()();
        if self.thread.take().unwrap().join().is_err() {
            eprintln!("Device worker panicked");
        }
    }
}
