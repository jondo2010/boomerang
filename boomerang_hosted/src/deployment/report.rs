//! Native diagnostics, external control, and retained observation for one local deployment.
//!
//! Workers send failure candidates to the exclusive coordinator. Deadline inspection submits failures directly on that same owner.
//! The coordinator selects the first cause; [`HostedFailure`] retains its native diagnostic detail.
//! Worker records preserve terminal, cleanup, and effect evidence after authored application state is destroyed.
//!
//! Application wiring obtains [`ExecutionObserver`] or [`ExecutionHandle`] from the runner before `run()`.
//! Observers share status without stop authority or thread handles.
//! Failure is observable before cleanup returns; success requires the owner to verify native joins.
//! [`JoinedReport`] then retains the final per-Enclave evidence.

use super::control::Control;
use boomerang_runtime::{
    error::ExecutionError,
    execution::application::ApplicationDefinition,
    sched::{effects::EffectSummary, machine::Terminal},
};
use boomerang_runtime_types::image::{EnclaveId, ReactorIndex};
use std::{collections::BTreeMap, sync::Arc};
use thiserror::Error;

/// Shared runtime operation classification used in native diagnostics and supervision.
///
/// This alias uses the same phases as the portable participant controller.
/// A native worker phase is diagnostic evidence; it does not independently select lifecycle transitions.
pub use boomerang_runtime::execution::deployment::ExecutionPhase as WorkerPhase;
/// The original runtime error or native diagnostic for the selected deployment failure.
///
/// [`HostedFailure`] associates this cause with an optional Enclave and the operation that failed.
/// Native setup, launch, panic, and deadline causes map to `ExecutionError::Platform` in the shared coordinator.
/// The complete native diagnostic remains available through execution observation and joined reports.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum FailureCause {
    /// Original bounded runtime failure.
    #[error("{0}")]
    Runtime(#[doc = "Original cause."] ExecutionError),
    /// Validation or resource setup failure.
    #[error("setup failed: {0}")]
    Setup(#[doc = "Setup diagnostic."] String),
    /// Thread launch failure.
    #[error("worker launch failed: {0}")]
    Launch(#[doc = "Platform diagnostic."] String),
    /// Authored or platform unwind.
    #[error("panic: {0}")]
    Panic(#[doc = "Available unwind diagnostic."] String),
    /// Native supervision deadline expired.
    #[error("native supervision deadline expired")]
    Deadline,
}
/// Native details for the deployment failure selected by the shared coordinator.
///
/// Workers and the supervisor submit candidate failures through native control.
/// The coordinator retains the first cause across the complete local deployment.
/// Cloned observers and joined reports share that retained native diagnostic through `Arc`.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
#[error("{enclave:?} {operation:?}: {cause}")]
pub struct HostedFailure {
    /// Reporting Enclave, or `None` for a deployment-wide setup or platform failure.
    pub enclave: Option<EnclaveId<'static>>,
    /// Operation at the failing boundary.
    pub operation: WorkerPhase,
    /// Original error or available diagnostic.
    pub cause: FailureCause,
}
impl HostedFailure {
    /// Preserves a runtime cause or maps a native diagnostic to the shared platform-error classification.
    pub(crate) fn runtime_error(&self) -> ExecutionError {
        match self.cause {
            FailureCause::Runtime(error) => error,
            _ => ExecutionError::Platform,
        }
    }
}
/// Evidence from one local Enclave, retained after the application is destroyed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EnclaveReport {
    /// Last machine terminal result, if execution reached one.
    pub terminal: Option<Terminal>,
    /// The runner destroyed the initialized application without an unwind.
    pub cleanup_complete: bool,
    /// Available direct-effect summaries indexed by this Enclave's reactor indices.
    pub effects: BTreeMap<ReactorIndex, EffectSummary>,
}

impl EnclaveReport {
    /// Copy the available summaries before the owner drops the application.
    pub(crate) fn collect_effects<D: ApplicationDefinition>(
        read: impl Fn(ReactorIndex) -> Result<EffectSummary, ExecutionError>,
    ) -> BTreeMap<ReactorIndex, EffectSummary> {
        D::schedule()
            .enclave()
            .reactors()
            .keys()
            .filter_map(|reactor| read(reactor).ok().map(|summary| (reactor, summary)))
            .collect()
    }

    /// Check graceful termination and local cleanup independently of peer or thread status.
    pub fn is_graceful(&self) -> bool {
        self.terminal == Some(Terminal::Graceful) && self.cleanup_complete
    }
}

/// Execution evidence and native thread status for a selected local worker.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkerReport {
    /// Terminal, cleanup and effect evidence from the worker's Enclave.
    pub execution: EnclaveReport,
    /// The execution owner joined this worker's native thread.
    /// Workers that never launch retain `false`.
    pub joined: bool,
}

/// Stable deployment diagnostics after the owner joins all retained native threads.
///
/// [`crate::DeploymentRunner::run`] returns this report after it verifies native joins.
/// Joining confirms thread exit; success additionally depends on the retained failure, terminal, and cleanup evidence.
/// A selected worker without a launched thread still has a diagnostic row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JoinedReport {
    /// First failure across all workers and native supervision boundaries.
    pub failure: Option<Arc<HostedFailure>>,
    /// Per-Enclave diagnostics, not independent failure domains.
    pub workers: BTreeMap<EnclaveId<'static>, WorkerReport>,
}

/// Evidence missing from a completed local deployment.
#[derive(Debug, Error)]
pub enum CompletionError {
    /// First failure retained by the coordinator.
    #[error(transparent)]
    Failed(#[from] Arc<HostedFailure>),
    /// A native worker did not join.
    #[error("worker did not join: {0:?}")]
    Unjoined(#[doc = "Worker identity."] EnclaveId<'static>),
    /// A worker joined without graceful termination and cleanup.
    #[error("incomplete shutdown for {0:?}")]
    Incomplete(#[doc = "Worker identity."] EnclaveId<'static>),
}

impl JoinedReport {
    /// Require all joins and graceful cleanup before reporting success.
    pub fn check_completion(self) -> Result<Self, CompletionError> {
        if let Some(failure) = self.failure {
            return Err(failure.into());
        }
        for (id, worker) in &self.workers {
            if !worker.joined {
                return Err(CompletionError::Unjoined(*id));
            }
            if !worker.execution.is_graceful() {
                return Err(CompletionError::Incomplete(*id));
            }
        }
        Ok(self)
    }
}

/// Deployment observation that distinguishes immediate failure from verified successful completion.
///
/// A failure becomes visible before live factories, callbacks, or cleanup operations return.
/// Success requires the execution owner to complete native joining.
/// Neither an observer nor this value owns worker handles.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalStatus {
    /// Initialization, execution, or cleanup remains live.
    Pending,
    /// First failure, available before worker cleanup completes.
    Failed(#[doc = "Retained first cause."] Arc<HostedFailure>),
    /// The caller verified every launched worker's native join.
    Succeeded,
}
/// Shared status observation without worker ownership or stop authority.
///
/// Application wiring obtains this handle from [`crate::DeploymentRunner::observer`] before `run()`.
/// Clones observe the same first failure and joined-success evidence.
/// Failure observation requires coordinator progress, but no additional Enclave worker turn.
/// The thread inside `run()` drives coordination and verifies native joins.
#[derive(Clone)]
pub struct ExecutionObserver(pub(super) Arc<Control>);
impl ExecutionObserver {
    /// Reads published terminal status without requiring an Enclave worker turn.
    pub fn status(&self) -> TerminalStatus {
        self.0.status()
    }
    /// Blocks until failure is retained or the execution owner verifies successful joins.
    ///
    /// This method never drives coordination or joins threads.
    /// Another thread must execute [`crate::DeploymentRunner::run`] while this observer waits.
    pub fn wait(&self) -> TerminalStatus {
        self.0.wait()
    }
    /// Publishes a supervisor revision after an externally controlled [`crate::SupervisorClock`] advances.
    ///
    /// Call this method when that clock returns `None` from [`crate::SupervisorClock::wait_for`].
    /// Native monotonic supervision uses timed waits without this notification.
    pub fn notify_supervisor(&self) {
        self.0.wake.publish();
    }
}

/// External control for a deployment whose calling thread executes [`crate::DeploymentRunner::run`].
///
/// Obtain this handle through [`crate::DeploymentRunner::handle`] before calling `run()`.
/// Clones share stop authority and retained status, but own no application or native handles.
/// Failure remains observable while an authored operation blocks. Successful completion requires verified native joins.
/// Dropping this handle does not stop execution.
#[derive(Clone)]
pub struct ExecutionHandle(pub(super) Arc<Control>);
impl ExecutionHandle {
    /// Queues `request` for the coordinator without waiting for its application or worker cleanup.
    /// Success means inbox acceptance. The coordinator selects and applies the deployment-wide stop instruction later.
    /// A request before `run()` preserves resource preparation and factory barriers.
    ///
    /// # Errors
    ///
    /// Returns capacity failure if the bounded control inbox is full, or a platform failure if its consumer retired.
    /// After verified completion, returns the retained runtime failure or success without queuing another request.
    pub fn stop(
        &self,
        request: boomerang_runtime::sched::lifecycle::StopRequest,
    ) -> Result<(), ExecutionError> {
        self.0.stop(request)
    }
    /// Reads the retained failure or verified completion without waiting for a worker turn.
    pub fn status(&self) -> TerminalStatus {
        self.0.status()
    }
    /// Waits for retained failure or verified completion while another thread executes `run()`.
    pub fn wait(&self) -> TerminalStatus {
        self.0.wait()
    }
    /// Returns status observation without stop authority.
    pub fn observer(&self) -> ExecutionObserver {
        ExecutionObserver(self.0.clone())
    }
}
