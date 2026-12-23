//! Borrowed permission for state initialization after local resource validation.
//!
//! [`ApplicationResources`](super::ApplicationResources) issues this context inside its binding initialization callback.
//! Hosted deployment enters that callback after every worker completes resource preparation.
//! Standalone and constrained adapters use the same context after their applicable startup checks.
//! Generated binding constructors require a borrow of the context before they invoke authored state factories.
//!
//! [`InitializationContext::with_resources`] supports adapters that retain separate machine and admission owners.
//! It validates those owners before it calls their binding initializer.
//! The context has no public constructor and implements neither `Clone` nor `Copy`.
//! Callers cannot retain the borrowed context beyond the initialization callback.

use crate::{
    error::ExecutionError,
    sched::{admission::AdmissionGate, effects::EffectPolicy, machine::Machine},
    storage::scheduler::SchedulerStorage,
    time::ExecutionEpoch,
};

/// Runtime-issued permission to invoke reactor state factories during validated initialization.
///
/// Generated `BindingResources::initialize` and `ApplicationBindings::new` require this context.
/// Application factories borrow it through [`super::ApplicationResources::try_initialize`] or [`Self::with_resources`].
/// Hosted binding factories receive the same borrow through `FactoryContext::initialization`.
/// Resource preparation callbacks receive an epoch without this permission.
///
/// The context validates local resources; deployment adapters still control their resource barrier.
/// Arbitrary application code remains free to perform other work inside its construction callbacks.
pub struct InitializationContext {
    /// Validated epoch shared by the machine and its admission backing.
    epoch: ExecutionEpoch,
}

impl InitializationContext {
    /// Returns the execution epoch validated before this callback started.
    pub fn epoch(&self) -> ExecutionEpoch {
        self.epoch
    }

    /// Validates independent machine and admission owners before invoking their binding initializer.
    ///
    /// `machine` supplies the checked schedule and execution epoch.
    /// `gate` must retain admission backing for that same schedule and epoch.
    /// `initialize` receives a context borrow that remains valid only during this call.
    /// Its result can own bindings but cannot retain that borrow.
    ///
    /// Full application construction uses [`super::ApplicationResources::initialize_with_bindings`] instead.
    /// Multi-Enclave adapters call this method only after their deployment-wide resource barrier.
    /// This method creates no threads, allocations, or synchronization objects.
    ///
    /// # Errors
    ///
    /// Returns [`ExecutionError::StaleIdentity`] before invoking `initialize` if the gate differs from the machine.
    /// Otherwise, returns the initializer's result.
    pub fn with_resources<S, E, G, R>(
        machine: &Machine<'_, S, E>,
        gate: &mut G,
        initialize: impl FnOnce(&Self) -> Result<R, ExecutionError>,
    ) -> Result<R, ExecutionError>
    where
        S: SchedulerStorage,
        E: EffectPolicy,
        G: AdmissionGate,
    {
        initialize(&Self::checked(machine, gate)?)
    }

    /// Check the actual gate after all platform setup and before the factory borrows the context.
    pub(super) fn checked<S: SchedulerStorage, E: EffectPolicy, G: AdmissionGate>(
        machine: &Machine<'_, S, E>,
        gate: &mut G,
    ) -> Result<Self, ExecutionError> {
        let epoch = machine.profile().epoch;
        if !gate.with(|state| state.matches(machine.image(), epoch)) {
            return Err(ExecutionError::StaleIdentity);
        }
        Ok(Self { epoch })
    }
}
