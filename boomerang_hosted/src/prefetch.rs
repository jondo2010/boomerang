//! Coordinate indexed readers with native failure wakeups and logical waits.
use crate::LocalInbox;
use anyhow::Result;
use boomerang_replay::Prefetch;
use boomerang_runtime::execution::setup::Pacing;
use std::sync::Arc;

/// Ensure every exit path joins storage workers, including partial startup and unwind.
pub struct PrefetchWorkers(Vec<Arc<dyn Prefetch>>);
impl PrefetchWorkers {
    /// Take ownership before schedule validation so every exit joins all readers.
    pub fn new(readers: Vec<Arc<dyn Prefetch>>) -> Self {
        Self(readers)
    }

    /// Start readers before the native clock. Cancel peers when any reader fails.
    pub fn start<V>(&self, inbox: &mut LocalInbox<V>, pacing: Pacing) -> Result<()> {
        if !self.0.is_empty() {
            let cancel = self.cancellation();
            for worker in &self.0 {
                let wake = inbox.failure_handle();
                let cancel = cancel.clone();
                worker.start(Box::new(move || {
                    cancel();
                    let _ = wake.request();
                }))?;
            }
            if pacing == Pacing::Logical {
                let active = self.0.clone();
                inbox.on_refill(move || active.iter().all(|w| w.ready().is_ok()));
            }
        }
        Ok(())
    }

    /// Wake logical waits on every queue when any background operation fails.
    pub fn cancellation(&self) -> impl Fn() + Clone + Send + Sync + 'static {
        let peers: std::sync::Arc<[_]> = self.0.iter().map(std::sync::Arc::downgrade).collect();
        move || {
            for worker in peers.iter().filter_map(std::sync::Weak::upgrade) {
                worker.cancel();
            }
        }
    }

    /// Signal every worker before waiting for any one of them.
    fn shutdown(&self) {
        for worker in &self.0 {
            worker.cancel();
        }
        for worker in &self.0 {
            worker.stop();
        }
    }

    /// Join before checking errors to include failures racing with shutdown.
    pub fn finish(&mut self) -> Result<()> {
        self.shutdown();
        let active = std::mem::take(&mut self.0);
        active.iter().try_for_each(|worker| worker.status())
    }
}
impl Drop for PrefetchWorkers {
    fn drop(&mut self) {
        self.shutdown();
    }
}
