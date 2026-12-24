//! Static ingress backing and typed local route destinations.

use crate::EmbassySignal;
use boomerang_runtime::{
    error::ExecutionError,
    execution::{
        application::ApplicationDefinition, deployment::RouteResolver, ingress::IngressGate,
    },
    sched::admission::{AdmissionGate, AdmissionState},
    storage::AdmissionSlot,
    time::ExecutionEpoch,
};
use core::cell::RefCell;
use embassy_sync::blocking_mutex::{raw::CriticalSectionRawMutex, Mutex};
use tinymap::TinyMapMut;

/// Canonical ingress backing shared by a worker and its route publishers.
///
/// Place this owner in static storage before creating handles. A cross-core
/// caller must install a multicore critical-section implementation.
pub struct SharedIngressBacking<G> {
    /// Runtime-owned admission and typed payload staging.
    gate: Mutex<CriticalSectionRawMutex, RefCell<Option<G>>>,
}

impl<G> SharedIngressBacking<G> {
    /// Wraps the gate that the generated application prepared.
    pub const fn new(gate: G) -> Self {
        Self {
            gate: Mutex::new(RefCell::new(Some(gate))),
        }
    }

    /// Borrows this stable backing for a worker or route publisher.
    pub const fn handle(&'static self) -> SharedIngress<G> {
        SharedIngress(self)
    }

    /// Releases any remaining input values after the platform retires every handle user.
    pub fn retire(&self) {
        let gate = self.gate.lock(|gate| gate.borrow_mut().take());
        drop(gate);
    }

    /// Lends the canonical gate under the platform critical section.
    fn access<R>(&self, operation: impl FnOnce(&mut G) -> R) -> R {
        self.gate
            .lock(|gate| operation(gate.borrow_mut().as_mut().expect("live ingress backing")))
    }
}

/// Copyable handle to one static canonical ingress backing.
pub struct SharedIngress<G: 'static>(
    #[doc = "Static owner shared by all worker and publisher handles."]
    &'static SharedIngressBacking<G>,
);

impl<G> Copy for SharedIngress<G> {}
impl<G> Clone for SharedIngress<G> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<G: AdmissionGate> AdmissionGate for SharedIngress<G> {
    fn with<R>(&mut self, operation: impl FnOnce(&mut AdmissionState<'_>) -> R) -> R {
        self.0.access(|gate| gate.with(operation))
    }

    fn with_acceptance<R>(&mut self, operation: impl FnOnce(&mut AdmissionState<'_>) -> R) -> R {
        self.0.access(|gate| gate.with_acceptance(operation))
    }
}

impl<G: IngressGate> IngressGate for SharedIngress<G> {
    type Value = G::Value;

    fn with_ingress<R>(
        &mut self,
        operation: impl FnOnce(
            &mut AdmissionState<'_>,
            &mut TinyMapMut<'_, AdmissionSlot, Option<Self::Value>>,
        ) -> R,
    ) -> R {
        self.0.access(|gate| gate.with_ingress(operation))
    }
}

/// Checked, typed resolver for one compiler-selected destination.
pub struct RouteDestination<D: ApplicationDefinition> {
    /// Shared canonical admission and typed payload backing.
    gate: SharedIngress<D::Gate>,
    /// Notification endpoint consumed by the destination worker.
    signal: &'static EmbassySignal,
}

impl<D: ApplicationDefinition> RouteDestination<D>
where
    D::Gate: IngressGate,
{
    /// Checks that the gate belongs to the generated destination and epoch.
    pub fn new(
        mut gate: SharedIngress<D::Gate>,
        signal: &'static EmbassySignal,
        epoch: ExecutionEpoch,
    ) -> Result<Self, ExecutionError> {
        if !gate.matches_schedule(&D::schedule(), epoch) {
            return Err(ExecutionError::StaleIdentity);
        }
        Ok(Self { gate, signal })
    }
}

impl<D: ApplicationDefinition> RouteResolver<D> for RouteDestination<D>
where
    D::Gate: IngressGate,
{
    type Gate = SharedIngress<D::Gate>;
    type Signal = &'static EmbassySignal;

    fn resolve(&self) -> Result<(Self::Gate, Self::Signal), ExecutionError> {
        Ok((self.gate, self.signal))
    }
}
