//! Worker ownership of captured native values before ordinary ingress transfer.
//!
//! Preflight preparation creates the bounded channel and installs this receiver in the application gate.
//! Producer endpoints reserve through the existing canonical admission gate before capture.
//! Queued values retain those reservations, so they add no independent completion counter or payload capacity.
//!
//! Each application turn receives at most one message without waiting.
//! The shared runtime validates that message before its existing claim and payload-pool transfer.
//! Receiver destruction cancels queued reservations before it destroys their values outside admission serialization.
//! Peer routes continue to use the same canonical gate directly during this migration step.

use super::input::InputSender;
use crate::HostedSignal;
use boomerang_runtime::{
    error::ExecutionError,
    execution::{
        failure::FailureSignal,
        ingress::{CapturedInput, IngressGate},
    },
    sched::admission::{AdmissionGate, AdmissionState},
    storage::AdmissionSlot,
};
use concurrent_queue::ConcurrentQueue;
use std::sync::Arc;
use tinymap::TinyMapMut;

/// Worker-owned native inbox above the existing canonical admission adapter.
pub(crate) struct Inbox<G: IngressGate> {
    /// Existing canonical admission and typed staging backing, still shared with reservation and peer route producers.
    gate: G,
    /// Sole receiver; no producer clone retains this endpoint.
    receiver: Arc<ConcurrentQueue<CapturedInput<G::Value>>>,
    /// Retained signal used when receiver retirement cancels queued obligations.
    signal: HostedSignal,
}

impl<G: IngressGate + Clone> Inbox<G> {
    /// Allocates a transport buffer during worker preflight, bounded by canonical admission capacity.
    /// A zero-capacity application uses one empty transport slot; canonical reservation still rejects every input.
    pub fn new(
        mut gate: G,
        signal: HostedSignal,
        scope: boomerang_runtime::diagnostics::Scope<'static>,
    ) -> (Self, InputSender<G>) {
        let capacity = gate.with(|state| state.capacity());
        let receiver = Arc::new(ConcurrentQueue::bounded(capacity.max(1)));
        let input = InputSender {
            scope,
            gate: gate.clone(),
            sender: receiver.clone(),
            signal: signal.clone(),
        };
        (
            Self {
                gate,
                receiver,
                signal,
            },
            input,
        )
    }
}

impl<G: IngressGate> AdmissionGate for Inbox<G> {
    fn with<R>(&mut self, operation: impl FnOnce(&mut AdmissionState<'_>) -> R) -> R {
        self.gate.with(operation)
    }
    fn with_acceptance<R>(&mut self, operation: impl FnOnce(&mut AdmissionState<'_>) -> R) -> R {
        self.gate.with_acceptance(operation)
    }
}

impl<G: IngressGate> IngressGate for Inbox<G> {
    type Value = G::Value;
    fn receive<F: FailureSignal>(&mut self, signal: &F) -> Result<(), ExecutionError> {
        // Avoid the queue's empty-pop fence on ordinary turns without native input.
        // A racing publication retains a wake after its push; token registration prevents a lost input.
        if self.receiver.is_empty() {
            return Ok(());
        }
        if let Ok(message) = self.receiver.pop() {
            message.admit(&mut self.gate, signal)?;
        }
        Ok(())
    }
    fn with_ingress<R>(
        &mut self,
        operation: impl FnOnce(
            &mut AdmissionState<'_>,
            &mut TinyMapMut<'_, AdmissionSlot, Option<Self::Value>>,
        ) -> R,
    ) -> R {
        self.gate.with_ingress(operation)
    }
    fn with_ingress_acceptance<R>(
        &mut self,
        operation: impl FnOnce(
            &mut AdmissionState<'_>,
            &mut TinyMapMut<'_, AdmissionSlot, Option<Self::Value>>,
        ) -> R,
    ) -> R {
        self.gate.with_ingress_acceptance(operation)
    }
}

impl<G: IngressGate> Drop for Inbox<G> {
    fn drop(&mut self) {
        self.receiver.close();
        while let Ok(message) = self.receiver.pop() {
            drop(message.cancel(&mut self.gate, &self.signal));
        }
    }
}

#[cfg(test)]
mod test;
