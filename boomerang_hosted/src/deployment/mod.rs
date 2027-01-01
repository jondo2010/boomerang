//! Native execution and lifecycle supervision of one compiled local deployment.
//!
//! Application wiring transfers the complete generated `DeploymentParts` through [`DeploymentRunner::add_prepared_deployment`].
//! The build script owns topology and membership; the runner supplies clocks, native workers, and lifecycle supervision.
//! Registration retains construction closures; it does not execute those closures.
//! [`DeploymentRunner::run`] validates the selected local routes before launching one worker per Enclave.
//! Each worker owns one application instance and the shared runtime's `Participant` controller.
//! The shared `Coordinator` selects startup release, deployment stop, idle completion, and the first failure.
//!
//! # Startup sequence
//!
//! 1. Each worker validates its clock and prepares bounded application resources.
//! 2. Each worker constructs its additional binding resources on that same thread.
//! 3. All workers publish preparation before any authored state factory executes.
//! 4. Generated initialization resolves compiled peers through [`FactoryContext`].
//! 5. All factories finish before the coordinator releases reaction execution and external input exports.
//! 6. The execution owner verifies actual worker exits before success becomes observable.
//!
//! # Coordinator execution
//!
//! [`DeploymentRunner::run`] drives coordination on the caller, normally `main`, until every worker joins.
//! Obtain [`ExecutionHandle`] through [`DeploymentRunner::handle`] before calling `run()` for external stop and status access.
//! [`ExecutionObserver`] supplies status without stop authority.
//! The same caller inspects optional deadlines while it processes lifecycle events.
//! A blocked authored operation does not prevent peer coordination or failure observation.
//! `run()` returns after native joins. A non-returning authored operation prevents its return.
//!
//! Public [`WorkerInputs`] lookups remain unavailable before startup release.
//! Factory route binding uses a separate setup path because those destinations must exist before reactions start.
//! A later failure does not revoke the completed startup milestone.
//! The coordinator then controls admission closure and failed-machine cleanup.
//!
//! # Implementation boundaries
//!
//! `runner.rs` registers definitions, validates routes, and assembles startup.
//! `config.rs` defines application options and native platform extension traits.
//! `destinations.rs` resolves compiler-selected peers from an immutable startup registry of prepared worker endpoints.
//! `input.rs` exposes prepared destinations to factories and external producers.
//! `report.rs` retains diagnostics and non-owning status observation.
//! `setup.rs` names the resource preparation and binding initialization constructors for prepared Enclave registration.
//! `worker.rs` constructs applications, supervises authored callbacks, and drives shared participants.
//! `control/mod.rs` defines the shared event inbox, addressed worker responses, and retained observation cells.
//! `control/coordinator.rs` owns portable policy, native handles, diagnostic rows, deadline inspection, and final joining.
//! `supervision/mod.rs` tracks worker-local callback phases and optional atomic deadline records.
//!
//! Producer acceptance acquires producer exclusion before destination admission.
//! Ordinary worker claims acquire destination admission alone.
//! Callbacks, clock reads, payload destruction, and blocking thread waits execute outside admission locks.

mod clock;
mod config;
pub(crate) mod control;
mod destinations;
mod input;
#[cfg(feature = "output-observation")]
pub(crate) mod output;
#[cfg(feature = "output-observation")]
/// Only registered workers allocate observation slots.
type OutputService = Option<output::Service>;
#[cfg(not(feature = "output-observation"))]
/// No observation fields or services in the ordinary worker.
#[derive(Default)]
struct OutputService;
mod report;
mod runner;
mod setup;
mod supervision;
mod worker;
#[cfg(feature = "parallel")]
pub(crate) use worker::Executor;

#[cfg(all(test, feature = "parallel"))]
mod test_parallel;

pub use config::{Deadlines, ExecutionOptions, SupervisorClock, WorkerLauncher};
pub use input::{FactoryContext, WorkerInputs};
pub use report::{
    CompletionError, EnclaveReport, ExecutionHandle, ExecutionObserver, FailureCause,
    HostedFailure, JoinedReport, TerminalStatus, WorkerPhase, WorkerReport,
};
pub use runner::DeploymentRunner;
pub use setup::BindingSetup;

pub(crate) use control::{AdmissionMonitor, Control};
#[cfg(feature = "federated")]
pub(crate) use worker::panic_message;
