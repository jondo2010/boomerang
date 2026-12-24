//! Native input transport and shared admission access for one destination Enclave.
//!
//! Application preparation creates bounded admission backing in the shared runtime.
//! [`SharedGate`] retains that backing behind a native mutex.
//! Clones refer to the same admission records and typed value slots; they do not copy payloads or application state.
//! The shared runtime owns reservation, tag validation, cancellation, capacity, and finality algorithms.
//!
//! Deployment preparation also creates a bounded native inbox with one worker-owned receiver.
//! [`InputSender`] reserves through the canonical gate before clock capture.
//! It then moves the original value into that inbox without acquiring destination admission.
//! Queue acceptance completes producer publication; the destination worker validates the capture on a later turn.
//! A validation error selects deployment failure before reservation cancellation and value destruction.
//! Queued values retain their canonical reservations, so the channel adds no independent capacity or completion ledger.
//!
//! # Standalone and deployment use
//!
//! Standalone application wiring wraps its prepared gate with [`SharedGate::new`].
//! The deployment runner supplies its lifecycle interlock when it creates each worker gate.
//! Factories acquire prepared destinations through `FactoryContext::bind`.
//! External producers acquire an [`InputSender`] through `WorkerInputs::get` after startup release.
//! Peer route bindings continue to publish directly through their prepared [`SharedGate`].
//!
//! Reservation and validated staging acquire lifecycle control before destination admission after deployment attachment.
//! Native inbox publication itself acquires neither of these locks.
//! Ordinary worker claims acquire destination admission alone.
//! The attached admission monitor reads revision and outstanding obligations under the destination gate during idle validation.
//! The lifecycle interlock remains held during that inspection.
//!
//! Callbacks, payload destruction, clock reads, and capacity waits execute outside both locks.
//! Constructing a gate allocates its shared owners during setup.
//! Cloning retains those owners through reference counts.
//!
//! # Transport retirement
//!
//! `concurrent-queue` supplies the bounded buffer and atomic closure for this nonblocking input channel.
//! [`InputSender`] exposes publication; the private inbox owns all receipt and retirement operations.
//! The existing [`crate::HostedSignal`] supplies retained notification, so this buffer requires no separate sleeper or async notification storage.
//! Buffer allocation occurs during setup, including before the first real publication.
//! Receiver destruction explicitly closes the channel before draining and cancelling queued reservations.
//! A producer that retains a reservation then receives its original value if its send encounters the closed channel.
//! This close-before-drain order prevents a concurrent final send from stranding a reservation.
//! Notification-only channels use `crossbeam-channel` with endpoints retained throughout the signal's lifetime.

use boomerang_runtime::{
    execution::ingress::IngressGate,
    sched::admission::{AdmissionGate, AdmissionState},
    storage::AdmissionSlot,
};
use std::sync::{Arc, Mutex};
use tinymap::TinyMapMut;

pub(crate) mod inbox;
mod local;
pub(crate) use local::InboxStatus;
pub use local::{LocalInbox, LocalSender, StopHandle};
mod input;
pub use input::{InputReservation, InputSender};

/// Shared platform serialization over runtime-owned admission backing.
///
/// Each clone retains the shared backing and any deployment interlock.
/// Every clone serializes access to the same backing; no payload or callback state is cloned.
pub struct SharedGate<G> {
    /// One prepared admission backing shared by worker claims and concurrent producers.
    backing: Arc<Mutex<G>>,
    /// Optional deployment lifecycle authority, attached once before workers release startup.
    interlock: Option<Arc<crate::deployment::Control>>,
}
impl<G> SharedGate<G> {
    /// Wraps prepared admission `backing` for serialized worker and producer access.
    ///
    /// Standalone gates serialize access to this backing through one shared mutex.
    pub fn new(backing: G) -> Self
    where
        G: AdmissionGate + Send + 'static,
    {
        Self::with_control(backing, None)
    }

    /// Selects the admission interlock before the first gate clone.
    pub(crate) fn with_control(
        backing: G,
        interlock: Option<Arc<crate::deployment::Control>>,
    ) -> Self {
        Self {
            backing: Arc::new(Mutex::new(backing)),
            interlock,
        }
    }
    /// Locks the gate under the optional deployment admission interlock.
    fn access<R>(&self, operation: impl FnOnce(&mut G, bool) -> R) -> R {
        let enter = |closed| {
            operation(
                &mut self.backing.lock().expect("admission gate poisoned"),
                closed,
            )
        };
        if let Some(interlock) = &self.interlock {
            interlock.with_admission(enter)
        } else {
            enter(false)
        }
    }
}
impl<G> Clone for SharedGate<G> {
    fn clone(&self) -> Self {
        Self {
            backing: self.backing.clone(),
            interlock: self.interlock.clone(),
        }
    }
}
impl<G: AdmissionGate> AdmissionGate for SharedGate<G> {
    fn with<R>(&mut self, operation: impl FnOnce(&mut AdmissionState<'_>) -> R) -> R {
        self.backing
            .lock()
            .expect("admission gate poisoned")
            .with(operation)
    }
    fn with_acceptance<R>(&mut self, operation: impl FnOnce(&mut AdmissionState<'_>) -> R) -> R {
        self.access(|backing, closed| {
            backing.with(|state| {
                if closed {
                    state.exclude_external();
                }
                operation(state)
            })
        })
    }
}
impl<G: IngressGate> IngressGate for SharedGate<G> {
    type Value = G::Value;
    fn with_ingress<R>(
        &mut self,
        operation: impl FnOnce(
            &mut AdmissionState<'_>,
            &mut TinyMapMut<'_, AdmissionSlot, Option<Self::Value>>,
        ) -> R,
    ) -> R {
        self.backing
            .lock()
            .expect("admission gate poisoned")
            .with_ingress(operation)
    }
    fn with_ingress_acceptance<R>(
        &mut self,
        operation: impl FnOnce(
            &mut AdmissionState<'_>,
            &mut TinyMapMut<'_, AdmissionSlot, Option<Self::Value>>,
        ) -> R,
    ) -> R {
        self.access(|backing, closed| {
            backing.with_ingress(|state, values| {
                if closed {
                    state.exclude_external();
                }
                operation(state, values)
            })
        })
    }
}
impl<G: IngressGate + Send + 'static> SharedGate<G> {
    /// Creates a coordinator reader for the current admission evidence.
    pub(crate) fn admission_monitor(&self) -> crate::deployment::AdmissionMonitor {
        let backing = self.backing.clone();
        Box::new(move || {
            backing
                .lock()
                .expect("admission gate poisoned")
                .with(|state| state.evidence())
        })
    }
}
