//! External native producers for a destination worker's bounded input inbox.
//!
//! Deployment preparation creates an [`InputSender`] with the destination's canonical gate and signal.
//! Public exports release clones only after successful startup.
//! Producers reserve canonical capacity before sampling their clock.
//! Publication moves the original value into the bounded channel without acquiring destination admission.
//! The destination worker then validates its capture and assigns its delivery tag.
//!
//! Successful publication means inbox acceptance, not successful validation or callback execution.
//! Later validation errors fail the deployment through the retained signal.
//! Capacity, closure, known failure, clock, and transport rejection return the caller's original value.
//! Reservation cancellation still uses the canonical gate, including when the producer unwinds.

use crate::HostedSignal;
use boomerang_runtime::{
    error::AdmissionError,
    execution::{
        ingress::{CapturedInput, IngressGate, ReservationGuard},
        input::{InputError, InputRejection},
        timing::Clock,
    },
    time::ClockSample,
};
use boomerang_runtime_types::image::ActionIndex;
use concurrent_queue::{ConcurrentQueue, PushError};
use std::sync::Arc;

/// Released native input producer for one hosted destination Enclave.
///
/// [`crate::WorkerInputs::get`] returns this handle after successful deployment startup.
/// Clones share bounded capacity and the same destination inbox; they copy no payload or backing table.
/// Tag validation runs on the destination worker after inbox acceptance.
pub struct InputSender<G: IngressGate> {
    /// Destination identity for producer-side rejections.
    pub(super) scope: boomerang_runtime::diagnostics::Scope<'static>,
    /// Canonical reservation access; producers do not use it to stage captured values.
    pub(super) gate: G,
    /// Fixed-capacity value transport whose sole receiver belongs to the destination worker.
    pub(super) sender: Arc<ConcurrentQueue<CapturedInput<G::Value>>>,
    /// Destination wake evidence and the deployment's retained first failure.
    pub(super) signal: HostedSignal,
}

impl<G: IngressGate + Clone> Clone for InputSender<G> {
    fn clone(&self) -> Self {
        Self {
            scope: self.scope,
            gate: self.gate.clone(),
            sender: self.sender.clone(),
            signal: self.signal.clone(),
        }
    }
}

impl<G: IngressGate> InputSender<G> {
    /// Borrows canonical peer route access and notification from this prepared native endpoint.
    /// Deployment factories use these handles before public startup release.
    pub(crate) fn destination(&self) -> (&G, &HostedSignal) {
        (&self.gate, &self.signal)
    }

    /// Reserves canonical capacity for physical `action` before capture-time sampling.
    /// Dropping the returned guard cancels an unpublished reservation.
    pub fn reserve(&mut self, action: ActionIndex) -> Result<InputReservation<'_, G>, InputError> {
        Ok(InputReservation {
            action,
            scope: self.scope,
            reservation: ReservationGuard::reserve(&mut self.gate, &self.signal, action)
                .inspect_err(|cause| self.scope.reject(action, *cause))?,
            sender: &self.sender,
        })
    }

    /// Reserves capacity, samples `clock`, and transfers `value` into the destination inbox.
    ///
    /// Rejection returns the original value. Success transfers ownership before destination tag validation.
    pub fn submit<C: Clock>(
        &mut self,
        action: ActionIndex,
        clock: &mut C,
        value: G::Value,
    ) -> Result<(), InputRejection<G::Value>> {
        let reservation = match self.reserve(action) {
            Ok(reservation) => reservation,
            Err(cause) => return Err(InputRejection { cause, value }),
        };
        let sample = match clock.sample() {
            Ok(sample) => sample,
            Err(cause) => {
                reservation.scope.reject(action, InputError::Clock(cause));
                return Err(InputRejection {
                    cause: InputError::Clock(cause),
                    value,
                });
            }
        };
        reservation.publish(sample, value)
    }
}

/// One native producer's pre-capture capacity reservation for a bounded hosted inbox.
///
/// The shared runtime guard retains cancellation responsibility until channel acceptance succeeds.
pub struct InputReservation<'a, G: IngressGate> {
    /// Destination identity retained until publication.
    scope: boomerang_runtime::diagnostics::Scope<'static>,
    /// Destination action, even when the transport returns the value.
    action: ActionIndex,
    /// Canonical capacity and cancellation guard, borrowed from this producer's gate and signal.
    reservation: ReservationGuard<'a, G, HostedSignal>,
    /// Borrowed transport endpoint; publication increments no endpoint reference counts.
    sender: &'a ConcurrentQueue<CapturedInput<G::Value>>,
}

impl<G: IngressGate> InputReservation<'_, G> {
    /// Transfers `value` and its post-reservation `capture` sample into the worker's inbox.
    /// A full or retired transport returns the original value and cancels the reservation.
    pub fn publish(
        self,
        capture: ClockSample,
        value: G::Value,
    ) -> Result<(), InputRejection<G::Value>> {
        self.reservation
            .handoff(capture, value, |message| {
                self.sender.push(message).map_err(|error| match error {
                    PushError::Full(message) => {
                        (InputError::Admission(AdmissionError::Capacity), message)
                    }
                    PushError::Closed(message) => {
                        (InputError::Admission(AdmissionError::Closed), message)
                    }
                })
            })
            .inspect_err(|error| self.scope.reject(self.action, error.cause))
    }
}
