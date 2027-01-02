//! Native execution for Boomerang reactor applications.
//!
//! The concrete application crate selects this adapter above `boomerang_runtime`.
//! The compiler supplies portable application definitions, storage types, and callback bindings.
//! Application wiring supplies the native clock, execution profile, and authored state factories.
//! The shared runtime retains scheduling, admission, routing, and deployment lifecycle rules.
//! This crate supplies native synchronization, worker threads, panic supervision, and verified thread joins.
//!
//! # Execution choices
//!
//! Use [`run`] to drive one application on the calling thread.
//! Its application implements the shared `Steppable` trait with [`NativeClock`].
//! Compiler-generated application wrappers already implement that shared trait.
//! A physical-time wait blocks the calling thread; other unresolved prerequisites return as [`RunOutcome::Pending`].
//!
//! Use [`DeploymentRunner`] for one native worker per local Enclave.
//! Pass complete generated deployment parts to [`DeploymentRunner::add_prepared_deployment`] before calling [`DeploymentRunner::run`].
//! The build script owns topology and membership; application startup selects native platform policies.
//! Workers prepare runtime resources before any authored factory executes.
//! All factories finish before the shared coordinator releases reaction execution and external input exports.
//! `DeploymentRunner::run` owns coordination on the caller and returns a joined report.
//! Obtain [`DeploymentRunner::handle`] before `run()` for external stop requests and retained failure observation.
//! The caller also performs optional deadline inspection.
//! The `parallel` feature adds bounded callback helper threads to selected Enclaves.
//!
//! The `federated` feature enables `FederateRunner` for one generated member per process.
//! It coordinates immediate and delayed logical deliveries through the central TCP RTI.
//! Its `FederateReport` separates local Enclave cleanup from acknowledgment by the RTI.
//!
//! # Reactor data and input
//!
//! [`WorkerInputs::get`] supplies an [`InputSender`] after successful startup.
//! Aggregate registration returns generated input methods that retain native clock access and cache their producer endpoint.
//! Native producers reserve bounded capacity before capture, then move their values into the destination worker's inbox.
//! Successful publication means queue acceptance; the destination worker validates the captured time later.
//! Validation errors fail the deployment.
//! [`SharedGate`] still serializes canonical admission metadata and peer route publication.
//! Generated initialization resolves compiled local routes through [`FactoryContext`] before startup release.
//!
//! [`OwnedLeasePool`] stores concrete port payloads that source and destination bindings share through immutable tokens.
//! [`OwnedPayloadLease`] retains its backing until automatic release.
//! These values can connect reactors within one Enclave or across local Enclaves with shared memory.
//!
//! # Source map
//!
//! | File | Responsibility |
//! | --- | --- |
//! | `clock.rs` | Application time samples and native physical deadlines. |
//! | `runner.rs` | Synchronous execution on the caller's thread. |
//! | `signal/mod.rs` | Retained wake notifications and first-failure observation. |
//! | `signal/wake.rs` | Bounded channel transport for worker and coordinator wake requests. |
//! | `ingress/mod.rs` | Shared admission backing and lifecycle interlock attachment. |
//! | `ingress/input.rs` | Native producer endpoint and pre-capture reservation guard. |
//! | `ingress/inbox/mod.rs` | Worker-owned bounded receiver, validation, and cancellation during retirement. |
//! | `parallel.rs` | Prepared callback frames, parallel dispatch, and helper thread cleanup. |
//! | `storage.rs` | Native ownership of the portable lease backing. |
//! | `deployment/mod.rs` | Deployment context and explicit public exports. |
//! | `deployment/runner.rs` | Registration, route validation, and startup assembly. |
//! | `deployment/config.rs` | Lifecycle options and native launch and supervision mechanisms. |
//! | `deployment/destinations.rs` | Startup-only lookup of compiler-selected peer destinations. |
//! | `deployment/input.rs` | Prepared destination exports and factory-time peer binding. |
//! | `deployment/report.rs` | Native diagnostics and non-owning execution observation. |
//! | `deployment/setup.rs` | Deferred binding resource preparation and authored state initialization. |
//! | `deployment/worker.rs` | Per-Enclave construction, callback supervision, and participant execution. |
//! | `deployment/control/mod.rs` | Bounded control endpoints and immutable observations. |
//! | `deployment/control/coordinator.rs` | Exclusive coordinator, native handles, deadline inspection, and verified joins. |
//! | `deployment/supervision/mod.rs` | Worker-local phases and optional atomic deadline records. |

#![deny(missing_docs)]
#![deny(clippy::missing_docs_in_private_items)]
//!
//! ## Feature flags
#![doc = document_features::document_features!()]

mod capture;
#[cfg(feature = "replay")]
mod monitor;
#[cfg(feature = "replay")]
mod prefetch;
pub use capture::CaptureBinding;
#[cfg(feature = "replay")]
pub use monitor::DeliveryReport;
#[cfg(feature = "replay")]
#[doc(hidden)]
pub use monitor::ReplayMonitor;
#[cfg(feature = "replay")]
#[doc(hidden)]
pub use prefetch::PrefetchWorkers;
mod clock;
mod diagnostics;
pub use diagnostics::diagnostics;
mod commands;
pub use commands::CommandRows;
mod dynamic;
mod local;
mod worker;
pub use dynamic::{LocalStorage, PayloadRows, StorageLimits};
pub use local::{LocalError, PreparedLocal};
#[cfg(feature = "parallel")]
pub use local::{LocalResources, RunOptions};
#[cfg(feature = "federated")]
pub mod federated;
#[cfg(feature = "federated")]
pub use federated::{FederateReport, FederateRunner};
mod deployment;
mod ingress;
#[cfg(feature = "parallel")]
mod parallel;
#[cfg(feature = "parallel")]
pub use parallel::ParallelWorkers;
mod runner;
mod signal;
mod storage;
#[cfg(feature = "manual-clock")]
pub use clock::manual::{
    ClockDomainId, ClockReader, ManualClock, ManualClockRegistration, ManualClockSource,
};
pub use clock::{ExecutionClock, NativeClock};
#[cfg(feature = "output-observation")]
pub use deployment::output::{ObserveError, OutputEvidence, OutputObserver, OutputRequest};
pub use deployment::{
    BindingSetup, CompletionError, Deadlines, DeploymentRunner, EnclaveReport, ExecutionHandle,
    ExecutionObserver, ExecutionOptions, FactoryContext, FailureCause, HostedFailure, JoinedReport,
    SupervisorClock, TerminalStatus, WorkerInputs, WorkerLauncher, WorkerPhase, WorkerReport,
};
pub use ingress::{InputReservation, InputSender, LocalInbox, LocalSender, SharedGate, StopHandle};
pub use runner::{run, RunOutcome};
pub use signal::HostedSignal;
pub use storage::{NativeLeaseStorage, OwnedLeasePool, OwnedPayloadLease};

#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;
