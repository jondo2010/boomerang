//! Application-selected policy and native mechanisms for deployment construction.
//!
//! Application wiring passes [`ExecutionOptions`] into [`crate::DeploymentRunner`].
//! Its idle policy configures the shared coordinator.
//! Native worker construction uses the selected launcher. The coordinator loop performs optional deadline inspection.
//!
//! Platform integrations implement [`WorkerLauncher`] or [`SupervisorClock`] to replace the native defaults.
//! Compiler-generated code implements neither trait.
//! The supervision clock remains independent of application time so blocked authored operations do not prevent deadline observation.
//! Expiry retains failure; it does not terminate a thread or establish completed cleanup.

use super::report::WorkerPhase;
use boomerang_runtime::sched::lifecycle::IdlePolicy;
use std::{
    sync::Arc,
    thread::JoinHandle,
    time::{Duration, Instant},
};

/// Platform clock for monitoring native factories, callbacks, and cleanup operations.
///
/// The adapter supplies a monotonic default implementation.
/// Platform integrations and tests implement this trait when they supply a different supervision time source.
/// Compiler-generated application code uses the shared execution clock contract instead.
/// Supervision time remains independent because an authored operation can block its application's driver.
/// Both methods execute outside admission locks and must return promptly.
/// Worker entry uses `now`; the coordinator uses both methods during deadline inspection.
/// A blocking clock method stops that execution context, including caller-owned coordination.
///
/// `now` and `wait_for` use absolute durations from the same fixed supervision origin.
/// An externally controlled clock returns `None` from `wait_for` when time advances only through explicit control.
/// Its controller then calls [`crate::ExecutionObserver::notify_supervisor`] after each advance.
pub trait SupervisorClock: Send + Sync + 'static {
    /// Returns monotonic elapsed time from this clock's fixed supervision origin.
    fn now(&self) -> Duration;
    /// Converts the absolute supervision `deadline` into a native wait interval.
    ///
    /// Return `None` when the clock's controller supplies explicit supervisor notifications instead of timed waits.
    fn wait_for(&self, deadline: Duration) -> Option<Duration>;
}
/// Default supervision clock with a native monotonic origin independent of application time.
struct NativeSupervisorClock(Instant);
impl SupervisorClock for NativeSupervisorClock {
    fn now(&self) -> Duration {
        self.0.elapsed()
    }
    fn wait_for(&self, deadline: Duration) -> Option<Duration> {
        Some(deadline.saturating_sub(self.now()))
    }
}
/// Platform extension for launching an owned Enclave worker thread.
///
/// The adapter's default implementation uses `std::thread::Builder`.
/// Platform integrations and tests implement this trait for custom thread creation or controlled launch failure.
/// The compiler does not generate this implementation.
///
/// A successful launch must execute the supplied worker exactly once on the returned thread.
/// An error must leave no running worker from that launch attempt.
/// These requirements let the execution owner account for partial startup and verify every launched worker's exit.
pub trait WorkerLauncher: Send + Sync + 'static {
    /// Starts `worker` on a thread named `name` and returns that thread's owning handle.
    ///
    /// Return the original platform error if thread creation fails.
    fn launch(
        &self,
        name: String,
        worker: Box<dyn FnOnce() + Send>,
    ) -> std::io::Result<JoinHandle<()>>;
}
/// Default launcher for named native worker threads.
struct NativeLauncher;
impl WorkerLauncher for NativeLauncher {
    fn launch(
        &self,
        name: String,
        worker: Box<dyn FnOnce() + Send>,
    ) -> std::io::Result<JoinHandle<()>> {
        std::thread::Builder::new().name(name).spawn(worker)
    }
}
/// Optional maximum durations for authored operations measured by the supervisor clock.
///
/// Each `None` disables monitoring for that operation.
/// The calling thread inspects deadlines inside the coordinator loop.
/// Expiry retains deployment failure and wakes peers; it does not terminate the affected thread.
/// The execution owner retains that thread until it actually exits.
#[derive(Clone, Copy, Debug, Default)]
pub struct Deadlines {
    /// Maximum duration of one state factory.
    pub factory: Option<Duration>,
    /// Maximum duration of one callback.
    pub callback: Option<Duration>,
    /// Maximum duration of final application destruction.
    pub cleanup: Option<Duration>,
}
impl Deadlines {
    /// Returns the time limit for the active worker phase.
    pub(super) fn duration(self, phase: WorkerPhase) -> Option<Duration> {
        match phase {
            WorkerPhase::Factory => self.factory,
            WorkerPhase::Callback => self.callback,
            WorkerPhase::Cleanup => self.cleanup,
            _ => None,
        }
    }
    /// Reports whether any operation needs deadline checks.
    pub(super) fn enabled(self) -> bool {
        self.factory.is_some() || self.callback.is_some() || self.cleanup.is_some()
    }
}
/// Application-selected lifecycle policy and native startup mechanisms.
///
/// Application wiring passes these options to [`crate::DeploymentRunner::new`] or [`crate::DeploymentRunner::for_federate`].
/// The shared coordinator consumes the idle policy.
/// The adapter consumes deadline, supervisor-clock, and thread-launch selections.
/// Defaults keep an idle deployment alive, disable deadlines, and select the native clock and launcher.
pub struct ExecutionOptions {
    /// Shared coordinator policy for a deployment whose Enclaves become stably idle.
    pub idle: IdlePolicy,
    /// Optional native deadlines for authored operations.
    pub deadlines: Deadlines,
    /// Native supervisor time, separate from application clocks.
    pub supervisor_clock: Arc<dyn SupervisorClock>,
    /// Launcher used once for each selected Enclave worker.
    pub launcher: Arc<dyn WorkerLauncher>,
}
impl Default for ExecutionOptions {
    fn default() -> Self {
        Self {
            idle: IdlePolicy::KeepAlive,
            deadlines: Deadlines::default(),
            supervisor_clock: Arc::new(NativeSupervisorClock(Instant::now())),
            launcher: Arc::new(NativeLauncher),
        }
    }
}
