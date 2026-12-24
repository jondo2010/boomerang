//! Captured native values that cross a platform transport before destination validation.
//!
//! A producer first creates a canonical reservation through [`ReservationGuard`].
//! Its handoff transfers the value and that existing reservation to this message.
//! The destination remains responsible for the reservation while the message waits in transit.
//! Transport acceptance assigns no delivery tag and does not prove callback execution.
//!
//! The worker calls [`CapturedInput::admit`] before its ordinary typed ingress transfer.
//! Admission uses the same tag assignment and slot validation as direct producer publication.
//! Invalid queued input selects execution failure before cancellation or payload destruction.
//! A platform that retires its receiver cancels every remaining message explicitly.

use super::{IngressGate, ReservationGuard};
use crate::{
    error::{AdmissionError, ExecutionError},
    execution::{failure::FailureSignal, input::InputError},
    sched::admission::Reservation,
    time::ClockSample,
};
use boomerang_runtime_types::image::ActionIndex;

/// One owned native value and its pre-capture reservation, pending destination-worker validation.
///
/// [`ReservationGuard::handoff`] creates this message for platform channel implementations.
/// A transport must resolve each retained message through [`Self::admit`] or [`Self::cancel`].
/// Dropping the message alone does not retire its canonical reservation.
#[must_use = "a captured input must be admitted or cancelled to retire its reservation"]
pub struct CapturedInput<T> {
    /// Existing canonical obligation retained across the transport boundary.
    pub(super) reservation: Reservation,
    /// Compiled physical action checked when the reservation was created.
    pub(super) action: ActionIndex,
    /// Producer sample taken after capacity reservation.
    pub(super) capture: ClockSample,
    /// Original concrete value; transport and admission require no `Clone` implementation.
    pub(super) value: T,
}

impl<T> CapturedInput<T> {
    /// Validates and stages this message on the destination worker.
    ///
    /// `gate` owns the same canonical reservation that the producer used.
    /// `signal` selects failure before rejection cancels the reservation or destroys the value.
    /// The existing claim path later transfers a valid staged value into worker payload storage.
    pub fn admit<G: IngressGate<Value = T>, F: FailureSignal>(
        self,
        gate: &mut G,
        signal: &F,
    ) -> Result<(), ExecutionError> {
        let mut guard = ReservationGuard {
            gate,
            signal,
            reservation: Some(self.reservation),
            action: self.action,
        };
        match guard.try_publish(self.capture, self.value) {
            Ok(()) => Ok(()),
            Err(rejected) => {
                let cause = match rejected.cause {
                    InputError::Failed(cause)
                    | InputError::Clock(cause)
                    | InputError::Payload(cause) => cause,
                    InputError::Admission(AdmissionError::Timing) => ExecutionError::Timing,
                    InputError::Admission(AdmissionError::StaleIdentity) => {
                        ExecutionError::StaleIdentity
                    }
                    InputError::Admission(AdmissionError::GenerationExhausted) => {
                        ExecutionError::GenerationExhausted
                    }
                    InputError::Admission(AdmissionError::Capacity) => ExecutionError::Capacity {
                        resource: "ingress admissions",
                    },
                    InputError::Admission(AdmissionError::Closed | AdmissionError::Destination) => {
                        ExecutionError::Invocation
                    }
                };
                signal.latch(cause);
                drop(guard);
                drop(rejected.value);
                Err(cause)
            }
        }
    }

    /// Cancels this message's reservation and returns its value outside admission serialization.
    ///
    /// A retiring transport calls this method for messages that no worker can receive.
    /// Cancellation publishes a retained wake through `signal` after the gate operation returns.
    pub fn cancel<G: IngressGate<Value = T>, F: FailureSignal>(
        self,
        gate: &mut G,
        signal: &F,
    ) -> T {
        drop(ReservationGuard {
            gate,
            signal,
            reservation: Some(self.reservation),
            action: self.action,
        });
        self.value
    }
}
