//! Share application ownership across live and generated bindings.
//!
//! A running application borrows a compiled schedule and host storage.
//! A generated application uses static tables. [`ApplicationDefinition`](crate::execution::application::ApplicationDefinition) selects the default types for generated deployments.
//! The generated runner supplies fixed storage for a closed application.
//!
//! [`ApplicationResources`](crate::execution::application::ApplicationResources) validates the machine and gate before the factory receives an [`InitializationContext`](crate::execution::application::InitializationContext).
//! [`ApplicationInstance`](crate::execution::application::ApplicationInstance) retains the resulting bindings and execution policy across turns.
//! Platform runners use [`Steppable`](crate::execution::application::Steppable) to advance one turn at a time. They handle waits between turns.
//! Deployment coordinators use [`Enclave`](crate::execution::application::Enclave) for tag retirement and shared stop decisions.

use super::{driver::DriverStep, failure::FailureSignal, timing::Clock};
use crate::{error::ExecutionError, sched::lifecycle::StopRequest};

mod definition;
mod enclave;
mod initialization;
mod instance;

#[cfg(test)]
mod test;

pub use definition::ApplicationDefinition;
pub use enclave::{Enclave, IngressEnclave};
pub use initialization::InitializationContext;
pub use instance::{
    instantiate, instantiate_with_diagnostics, ApplicationInstance, ApplicationResources,
    DefinedInstance, DefinedResources,
};

/// Platform runners use this interface to control a complete application.
///
/// The instance supplies its resources to the selected
/// [execution policy](super::driver::ExecutionPolicy) on each turn.
///
/// `boomerang_codegen` implements this trait on the generated, named `GeneratedApplication<C, F>` wrapper.
/// [`ApplicationInstance`] also implements it for direct runtime consumers and platform runners.
pub trait Steppable {
    /// Clock that supplies this execution's physical timing evidence.
    type Clock: Clock;
    /// Signal that retains the first failure and platform notifications.
    type Signal: FailureSignal;

    /// Identify platform waits for this execution. Custom applications default to no capture.
    fn diagnostic_scope(&self) -> crate::diagnostics::Scope<'_> {
        Default::default()
    }
    /// Advance one bounded turn without blocking the caller.
    fn step(&mut self) -> Result<DriverStep, ExecutionError>;
    /// Request graceful shutdown or abort through the scheduler lifecycle.
    fn stop(&mut self, request: StopRequest) -> Result<(), ExecutionError>;
    /// Borrow the clock that belongs to this application.
    fn clock(&self) -> &Self::Clock;
    /// Borrow retained failure and notification evidence independently of scheduler turns.
    fn signal(&self) -> &Self::Signal;
}
