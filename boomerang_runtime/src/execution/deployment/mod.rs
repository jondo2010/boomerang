//! Shared deployment decisions around independently scheduled application instances.
//!
//! One coordinator manages the local Enclaves within one Federate.
//! Remote Federate protocols use separate state and revisions; network operations stay outside coordinator access.
//! Local idle and stop evidence do not establish distributed grants or federation-wide termination authority.
//!
//! [`Coordinator`](crate::execution::deployment::Coordinator) retains bounded membership, startup barriers, stop decisions, and the first failure.
//! It creates no worker and acquires no platform lock.
//! A platform implements [`CoordinationAccess`](crate::execution::deployment::CoordinationAccess) through direct exclusive access or a typed command/reply transport.
//! [`Participant`](crate::execution::deployment::Participant) applies changed decisions around one existing application instance's bounded turns.
//! The machine retains event ordering, ingress accounting, local completion proofs, and callback outcomes.
//!
//! Adapters validate selected route pairs before application state initialization.
//! Compiler-generated Enclave parts implement [`PreparedEnclave`](crate::execution::deployment::PreparedEnclave) and [`InitializeEnclave`](crate::execution::deployment::InitializeEnclave).
//! Adapters use these traits to construct bindings across their startup barriers.
//! These contracts retain existing execution storage and separate resource preparation from authored state initialization.
//! Generated composition selects peers through [`RouteResolver`](crate::execution::deployment::RouteResolver).
//! Adapters supply their prepared gates and signals.
//! They report cleanup separately from verified execution-context exit.
//! Fresh producer acceptance and final idle validation share the adapter's lifecycle interlock.
//! That interlock precedes destination admission locks; ordinary ingress claims need only the destination lock.

use crate::error::ExecutionError;

mod construction;
mod coordinator;
mod participant;
mod protocol;
mod routes;
mod startup;
mod stop;

pub use construction::{
    DeploymentRegistrar, EnclaveRegistrar, InitializeEnclave, ParallelEnclaveRegistrar,
    PrepareDeployment, PreparedDeployment, PreparedEnclave, PreparedParallelEnclave,
    WithStateFactories,
};
pub use coordinator::{Coordinator, DeploymentStatus, FailureRecord, MemberIndex, MemberState};
pub use participant::Participant;
pub use protocol::{CoordinationCommand, CoordinationView};
pub use routes::RouteResolver;
pub use startup::{validate_local_routes, SelectedEnclave};
pub use stop::StopControl;

/// Operation at which a deployment member reports failure or native supervision evidence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutionPhase {
    /// Validate configuration and prepare bounded resources before authored initialization.
    Preflight,
    /// Construct authored state on its assigned execution context.
    Factory,
    /// Retain initialized state behind the deployment startup barrier.
    Ready,
    /// Execute bounded scheduler turns.
    Running,
    /// Execute an authored callback outside runtime locks.
    Callback,
    /// Wait for an explicit external prerequisite.
    Waiting,
    /// Destroy authored state and release application resources.
    Cleanup,
    /// The execution body returned; platform exit verification remains separate.
    Exited,
}

/// Platform access to typed deployment decisions for an application participant.
///
/// Platform adapters implement this trait; compiler-generated application definitions do not.
/// A constrained adapter can borrow the coordinator directly.
/// A hosted adapter sends bounded commands to the thread that exclusively owns the coordinator.
/// Replies acknowledge completed mutation, including idle withdrawal before local machine mutation resumes.
/// Callbacks, clock reads, payload destruction, and capacity waits stay outside coordinator operations.
pub trait CoordinationAccess {
    /// Reads the published revision without coordinator access or a request/reply exchange.
    /// The maximum revision forces participants to inspect retained failure state.
    fn revision(&self) -> u64;
    /// Completes `command` for `member` before returning the acknowledged decision view.
    /// Final idle validation and acceptance closure precede acknowledgement of idle publication.
    /// Publish changed decisions before waking participants affected by startup, stop, or failure.
    fn coordinate(
        &self,
        member: MemberIndex,
        command: CoordinationCommand,
    ) -> Result<CoordinationView, ExecutionError>;
}

#[cfg(test)]
mod test;
