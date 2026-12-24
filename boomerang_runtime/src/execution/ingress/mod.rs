//! Bounded typed input over one canonical admission state.
//!
//! [`IngressBacking`](crate::execution::ingress::IngressBacking) pairs fixed typed value slots with runtime-owned admission metadata.
//! Each slot holds the concrete input type or a generated payload enum.
//! The producer owns its value until publication succeeds.
//! Direct publication moves the value into typed ingress storage without calling `Clone`.
//! Platform transports can first retain the value in an explicit bounded inbox for destination-worker validation.
//! Producers never access callback state or the worker's ordinary payload pool.
//!
//! # Ownership and admission
//!
//! The typed submission path uses these states:
//!
//! | State | Value owner | Admission obligation |
//! | --- | --- | --- |
//! | Free | Producer, before reservation | None |
//! | Reserved | Producer | Destination retains capacity before capture |
//! | In transit, if transported | Platform inbox | The same pre-capture reservation remains outstanding |
//! | Staged | Typed ingress slot | Destination retains the assigned tag |
//! | Claimed | Worker transfer guard | The same slot and tag remain accountable |
//! | Accepted | Worker payload pool | Admission retains its payload handle and tag |
//! | Work | Canonical machine work | Machine accounting replaces the admission obligation |
//!
//! [`submit`](crate::execution::ingress::submit) reserves capacity before it calls the clock.
//! Reservation rejection returns the original value without sampling time.
//! The producer samples outside the gate.
//! Publication validates the sample and assigns a tag under the destination gate.
//! It then moves the value into the reserved typed slot.
//! Rejection returns the original value to the caller.
//!
//! A channel adapter instead uses [`ReservationGuard::handoff`](crate::execution::ingress::ReservationGuard::handoff) after capture.
//! This operation transfers a [`CapturedInput`](crate::execution::ingress::CapturedInput) and its existing reservation without entering destination admission.
//! Success means transport acceptance; it does not assign a delivery tag.
//! The worker calls [`CapturedInput::admit`](crate::execution::ingress::CapturedInput::admit) through [`IngressGate::receive`](crate::execution::ingress::IngressGate::receive) before ordinary ingress transfer.
//! That validation uses the direct publication algorithm.
//! A queued validation error selects failure before cancellation or value destruction.
//! Receiver retirement must explicitly cancel every retained message.
//! The transport never adds capacity beyond the canonical reservations it retains.
//!
//! [`crate::execution::application::IngressEnclave::step_with_ingress`] selects the earliest staged value at a safe transfer boundary.
//! Its claim guard removes the value from the typed slot while retaining the admission record.
//! [`IngressBinding`](crate::execution::ingress::IngressBinding) moves the value into worker payload storage outside the gate.
//! Neither claiming nor insertion retires admission.
//! Accepted metadata retains responsibility until the machine queues or directly delivers that value.
//! The same accounting permits earlier accepted input to bypass a full heap of later events.
//!
//! Temporary worker-pool exhaustion restores the original value to its staged slot.
//! Restoration preserves the assigned tag, reservation identity, and consumed ingress capacity.
//! The worker retries transfer through later execution steps.
//! No additional queue absorbs rejected or blocked staged values.
//! New submission never waits for a free payload slot.
//!
//! # Cancellation, failure, and cleanup
//!
//! [`ReservationGuard`](crate::execution::ingress::ReservationGuard) cancels an unpublished reservation when the producer returns or unwinds.
//! An established failure rejects submission before ordinary closure or capacity errors when the signal check observes it.
//! Capture and transfer failures retain explicit errors instead of reporting successful delivery.
//! An unresolved transfer guard latches failure before it releases its admission record.
//! Its owned value drops after the gate operation returns.
//!
//! Graceful shutdown drains admitted work before its selected stop boundary.
//! Abort and failure select explicit cleanup for accepted or staged values.
//! Workers must continue the applicable cleanup steps until their retained obligations resolve.
//! Dropping a producer endpoint does not drain accepted work.
//! This module supplies per-destination admission; it does not supply a deployment-wide lifecycle interlock.
//!
//! Clock reads, callbacks, payload destruction, and capacity waits execute outside admission gates.
//! Value moves under a gate invoke no payload callback or destructor.
//! Worker bindings also return failed insertions with their original value.
//! This ownership rule permits rejection and cleanup after the gate returns.
//!
//! # Retained notifications
//!
//! Successful publication and cancellation publish a retained wake after the admission gate returns.
//! The worker reads a [`crate::execution::failure::WakeToken`] before it checks work.
//! It registers that token before it returns a pending result or waits.
//! A changed notification revision makes registration ready, even if another observer consumed the wake flag.
//! Platform adapters must preserve this check-and-register protocol.
//!
//! # Shared endpoints and costs
//!
//! Acquire a synchronized endpoint once during setup with [`crate::execution::application::ApplicationInstance::ingress`].
//! Reuse that handle across submissions.
//! Hosted deployments instead export their native transport sender after startup release.
//! Cloned synchronized gates must alias the same canonical admission and typed value storage.
//! [`IngressBacking`](crate::execution::ingress::IngressBacking) itself has no `Clone` implementation.
//! `boomerang_hosted::SharedGate` allocates its shared owner during construction.
//! Its clone operation increments an `Arc` reference count; it copies no payload, backing table, or callback state.
//!
//! The bounded runtime mechanics allocate no general memory after setup.
//! Payload construction, callbacks, and user-supplied adapters have their own allocation behavior.
//! A typed free list allocates reusable admission slots in O(1) time.
//! Three fixed min-heaps select the earliest staged value, accepted handle, and tagged obligation in O(1) time.
//! Publication, claim, restoration, and retirement update heap membership in O(log N) time.
//! Each heap orders equal tags by `AdmissionSlot`.
//! Claims retain their tagged membership until retirement, even while worker storage owns the value.
//! Empty admission capacity adds no slot traversal to the ordinary work path.
//! These costs exclude destination checks and tag assignment.
//! Native assignment inspects affected-reactor progress and applicable route floors.
//! Hosted canonical reservation, staging, and transfer access also incur mutex acquisition.
//! Transport handoff avoids destination admission serialization; it still publishes a retained notification.
//! Mutex acquisition can wait for another operation or host scheduling.
//!
//! # Native input and local routes
//!
//! Ordinary native ingress needs no logical source-progress promises.
//! Logical routes instead admit a source-transformed tag and carry separate progress evidence.
//! Physical routes reserve capacity before capture and use native assignment rules.
//! Routes share this typed transfer and canonical admission path.
//! See [`crate::sched::routes`] for route timing, source tickets, and destination acceptance.

use crate::{
    error::{AdmissionError, ExecutionError},
    execution::{
        failure::FailureSignal,
        input::{InputError, InputRejection},
        timing::Clock,
    },
    sched::admission::{
        AcceptedState, AdmissionBacking, AdmissionExt, AdmissionGate, AdmissionState,
        AdmissionTarget, Reservation,
    },
    storage::{inline_table, AdmissionSlot, Handle, InlineTable, PayloadHandle},
    time::{ClockSample, ExecutionEpoch, Tag},
};
use boomerang_runtime_types::image::{ActionIndex, LocalScheduleView};
use tinymap::TinyMapMut;

mod captured;
pub use captured::CapturedInput;

/// One serialization boundary for admission metadata and concrete ingress values.
///
/// Implementations lend both views from the same canonical backing.
/// Both tables use the same admission-slot keys and compiled admission count.
/// No callback, clock read, payload destruction, or capacity wait belongs inside this closure.
/// If an implementation supports `Clone`, each clone must share that backing and its serialization boundary.
pub trait IngressGate: AdmissionGate {
    /// Concrete value or generated payload enum for this destination Enclave.
    type Value;
    /// Receives at most one platform message before the existing typed transfer and driver turn.
    ///
    /// Channel adapters stage the received value through canonical admission validation.
    /// The default has no transport work. Implementations must not wait for a message.
    fn receive<F: FailureSignal>(&mut self, _signal: &F) -> Result<(), ExecutionError> {
        Ok(())
    }
    /// Executes one bounded operation over paired metadata and typed slots.
    fn with_ingress<R>(
        &mut self,
        operation: impl FnOnce(
            &mut AdmissionState<'_>,
            &mut TinyMapMut<'_, AdmissionSlot, Option<Self::Value>>,
        ) -> R,
    ) -> R;
    /// Serializes producer publication with platform lifecycle retirement.
    /// Worker claims and payload transfers use the ordinary destination-only gate.
    fn with_ingress_acceptance<R>(
        &mut self,
        operation: impl FnOnce(
            &mut AdmissionState<'_>,
            &mut TinyMapMut<'_, AdmissionSlot, Option<Self::Value>>,
        ) -> R,
    ) -> R {
        self.with_ingress(operation)
    }
}

/// Fixed-capacity typed slots paired with runtime-owned admission metadata.
///
/// Each value slot uses the same [`AdmissionSlot`] key as its admission record.
/// The compiled admission count sets both table lengths; `N` bounds their inline storage.
/// Platform adapters serialize this owner without sharing callback state or the worker payload pool.
/// This backing is not cloneable. Share a synchronized handle when several producers submit values.
pub struct IngressBacking<'i, T, const N: usize, const R: usize, const RT: usize = 0> {
    /// Reservation and progress records for this execution epoch.
    admission: AdmissionBacking<'i, N, R, RT>,
    /// Typed inputs indexed by their admission slots.
    values: InlineTable<AdmissionSlot, Option<T>, N>,
}

impl<'i, T, const N: usize, const R: usize, const RT: usize> IngressBacking<'i, T, N, R, RT> {
    /// Validates the compiled ingress capacity before creating empty typed slots.
    pub fn new(
        image: LocalScheduleView<'i>,
        epoch: ExecutionEpoch,
    ) -> Result<Self, ExecutionError> {
        let len = image.local().capacities.admissions as usize;
        Ok(Self {
            admission: AdmissionBacking::new(image, epoch)?,
            values: inline_table(len, |_| None)?,
        })
    }
}

impl<T, const N: usize, const R: usize, const RT: usize> AdmissionGate
    for IngressBacking<'_, T, N, R, RT>
{
    fn with<O>(&mut self, operation: impl FnOnce(&mut AdmissionState<'_>) -> O) -> O {
        self.admission.with(operation)
    }
}
impl<T, const N: usize, const R: usize, const RT: usize> IngressGate
    for IngressBacking<'_, T, N, R, RT>
{
    type Value = T;
    fn with_ingress<O>(
        &mut self,
        operation: impl FnOnce(
            &mut AdmissionState<'_>,
            &mut TinyMapMut<'_, AdmissionSlot, Option<T>>,
        ) -> O,
    ) -> O {
        self.admission
            .with(|state| operation(state, &mut self.values.as_mut()))
    }
}

/// Cancels an unpublished reservation when its producer returns or unwinds.
pub struct ReservationGuard<'a, G: IngressGate, F: FailureSignal> {
    /// Serializes publication and cancellation.
    gate: &'a mut G,
    /// Retains failures during producer cleanup.
    signal: &'a F,
    /// Live token until publication or cancellation.
    reservation: Option<Reservation>,
    /// Physical action that receives the input.
    action: ActionIndex,
}

impl<'a, G: IngressGate, F: FailureSignal> ReservationGuard<'a, G, F> {
    /// Reserves bounded capacity before the caller samples its clock.
    pub fn reserve(
        gate: &'a mut G,
        signal: &'a F,
        action: ActionIndex,
    ) -> Result<Self, InputError> {
        if let Some(error) = signal.failure() {
            return Err(InputError::Failed(error));
        }
        let reservation = gate.reserve(action).map_err(|error| {
            signal
                .failure()
                .map_or(InputError::Admission(error), InputError::Failed)
        })?;
        Ok(Self {
            gate,
            signal,
            reservation: Some(reservation),
            action,
        })
    }

    /// Publishes a captured value without invoking application code under the gate.
    pub fn publish(
        mut self,
        capture: ClockSample,
        value: G::Value,
    ) -> Result<(), InputRejection<G::Value>> {
        self.try_publish(capture, value)
    }

    /// Transfers captured-value responsibility to a platform transport without assigning its delivery tag.
    ///
    /// `send` returns `Ok` only after it retains the complete message.
    /// Rejection returns that same message and leaves cancellation with this guard.
    /// The transport must eventually call [`CapturedInput::admit`] or [`CapturedInput::cancel`] for every retained message.
    /// This closure runs outside admission serialization and must not unwind after retaining a message.
    pub fn handoff(
        mut self,
        capture: ClockSample,
        value: G::Value,
        send: impl FnOnce(CapturedInput<G::Value>) -> Result<(), (InputError, CapturedInput<G::Value>)>,
    ) -> Result<(), InputRejection<G::Value>> {
        if let Some(cause) = self.signal.failure() {
            return Err(InputRejection {
                cause: InputError::Failed(cause),
                value,
            });
        }
        let message = CapturedInput {
            reservation: self.reservation.expect("live reservation guard"),
            action: self.action,
            capture,
            value,
        };
        match send(message) {
            Ok(()) => {
                self.reservation = None;
                self.signal.publish();
                Ok(())
            }
            Err((cause, message)) => Err(InputRejection {
                cause,
                value: message.value,
            }),
        }
    }

    /// Validates publication while the caller retains the guard through error handling.
    fn try_publish(
        &mut self,
        capture: ClockSample,
        value: G::Value,
    ) -> Result<(), InputRejection<G::Value>> {
        if let Some(cause) = self.signal.failure() {
            return Err(InputRejection {
                cause: InputError::Failed(cause),
                value,
            });
        }
        let reservation = self.reservation.expect("live reservation guard");
        let result = self.gate.with_ingress_acceptance(|state, values| {
            let checked = (|| {
                if capture.epoch != state.epoch {
                    return Err(AdmissionError::StaleIdentity);
                }
                let tag = state.assign(reservation, self.action, capture)?;
                let revision = state.next_revision()?;
                let slot = reservation.id.slot;
                if values.get(slot).is_none_or(Option::is_some) {
                    return Err(AdmissionError::StaleIdentity);
                }
                Ok((tag, revision, slot))
            })();
            match checked {
                Err(cause) => Err(InputRejection {
                    cause: InputError::Admission(cause),
                    value,
                }),
                Ok((tag, revision, slot)) => {
                    values[slot] = Some(value);
                    state.replace(
                        reservation.id.slot,
                        Some(AcceptedState::Staged {
                            target: AdmissionTarget::Action(self.action),
                            tag,
                        }),
                    );
                    *state.last_native = Some(tag);
                    *state.revision = revision;
                    Ok(())
                }
            }
        });
        if result.is_ok() {
            self.reservation = None;
            self.signal.publish();
        }
        result
    }
}

impl<G: IngressGate, F: FailureSignal> Drop for ReservationGuard<'_, G, F> {
    fn drop(&mut self) {
        if let Some(reservation) = self.reservation.take() {
            match self.gate.cancel(reservation) {
                Ok(()) | Err(AdmissionError::StaleIdentity) => {}
                Err(AdmissionError::GenerationExhausted) => {
                    self.signal.latch(ExecutionError::GenerationExhausted)
                }
                Err(_) => self.signal.latch(ExecutionError::Invocation),
            }
            self.signal.publish();
        }
    }
}

/// Reserves, samples, and publishes one owned value without waiting for capacity.
pub fn submit<G: IngressGate, F: FailureSignal, C: Clock>(
    gate: &mut G,
    signal: &F,
    action: ActionIndex,
    clock: &mut C,
    value: G::Value,
) -> Result<(), InputRejection<G::Value>> {
    let guard = match ReservationGuard::reserve(gate, signal, action) {
        Ok(guard) => guard,
        Err(cause) => return Err(InputRejection { cause, value }),
    };
    let capture = match clock.sample() {
        Ok(capture) => capture,
        Err(cause) => {
            return Err(InputRejection {
                cause: InputError::Clock(cause),
                value,
            })
        }
    };
    guard.publish(capture, value)
}

/// Generated typed dispatch into the exclusive worker payload pool.
///
/// This trait is the ingress contract for compiler-generated multi-Enclave bindings.
/// Each implementation converts a destination Enclave's payload variants into its concrete worker pools.
/// Platform wrappers forward these operations without access to the producer's staging slots.
pub trait IngressBinding<T> {
    /// Moves an accepted routed value into exclusive worker storage.
    fn insert_route(
        &mut self,
        _route: boomerang_runtime_types::image::RouteIndex,
        value: T,
    ) -> Result<PayloadHandle, (ExecutionError, T)> {
        Err((ExecutionError::Invocation, value))
    }
    /// Moves an accepted value into worker storage or returns that exact value.
    ///
    /// The worker calls this method outside the admission gate.
    /// Capacity exhaustion preserves the claimed value for restoration to its ingress slot.
    fn insert_ingress(
        &mut self,
        action: ActionIndex,
        value: T,
    ) -> Result<PayloadHandle, (ExecutionError, T)>;
}

/// A worker claim retains its slot through payload storage and canonical commit.
pub(crate) struct Claim<'a, G: IngressGate, F: FailureSignal> {
    /// Serializes claim retirement and restoration.
    gate: &'a mut G,
    /// Retains transfer failures before the value drops.
    signal: &'a F,
    /// Token for the slot that still holds the tag obligation.
    reservation: Option<Reservation>,
    /// Action or route that receives the payload.
    target: AdmissionTarget,
    /// Assigned logical time preserved across retries.
    tag: Tag,
    /// Typed input until the worker transfers ownership.
    value: Option<G::Value>,
}

impl<'a, G: IngressGate, F: FailureSignal> Claim<'a, G, F> {
    /// Claims the earliest staged input without removing its tag obligation.
    pub(crate) fn take(gate: &'a mut G, signal: &'a F) -> Result<Option<Self>, ExecutionError> {
        let claimed = gate.with_ingress(|state, values| {
            let Some((tag, slot)) = state.first_staged() else {
                return Ok(None);
            };
            let target = match state.slots[slot].state.as_ref().unwrap() {
                AcceptedState::Staged { target, .. } => *target,
                _ => unreachable!(),
            };
            let value = values
                .get_mut(slot)
                .and_then(Option::take)
                .ok_or(ExecutionError::Invocation)?;
            state.replace(slot, Some(AcceptedState::Claimed { target, tag }));
            // Claiming preserves the tag and obligation seen by admission and progress scans.
            let reservation = Reservation {
                id: Handle {
                    epoch: state.epoch,
                    slot,
                    generation: state.slots[slot].generation,
                },
            };
            Ok(Some((reservation, target, tag, value)))
        })?;
        Ok(claimed.map(|(reservation, target, tag, value)| Self {
            gate,
            signal,
            reservation: Some(reservation),
            target,
            tag,
            value: Some(value),
        }))
    }

    /// Restores the same slot and tag for a retry after a capacity failure.
    fn restore(mut self, value: G::Value) -> Result<(), ExecutionError> {
        self.value = Some(value);
        let reservation = self.reservation.expect("live ingress claim");
        self.gate.with_ingress(|state, values| {
            state.claimed(reservation)?;
            let slot = reservation.id.slot;
            if values.get(slot).is_none_or(Option::is_some) {
                return Err(ExecutionError::Invocation);
            }
            values[slot] = self.value.take();
            state.replace(
                reservation.id.slot,
                Some(AcceptedState::Staged {
                    target: self.target,
                    tag: self.tag,
                }),
            );
            // A capacity retry preserves the same obligation without restarting machine scans.
            Ok(())
        })?;
        self.reservation = None;
        Ok(())
    }

    /// Retires the claim before the value drops outside the gate.
    fn discard(mut self) -> Result<(), ExecutionError> {
        let reservation = self.reservation.expect("live ingress claim");
        self.gate.with(|state| state.retire(reservation))?;
        self.reservation = None;
        // The owned value drops after the gate returns, even if producers retain gate clones.
        Ok(())
    }

    /// Transfers the input to scheduler storage or restores it when storage lacks capacity.
    pub(crate) fn transfer<
        S: crate::storage::scheduler::SchedulerStorage,
        E: crate::sched::effects::EffectPolicy,
    >(
        mut self,
        machine: &mut crate::sched::machine::Machine<'_, S, E>,
        bindings: &mut impl IngressBinding<G::Value>,
    ) -> Result<(), ExecutionError> {
        if let Some(error) = self.signal.failure() {
            machine.fail(error);
        }
        if machine.discards_ingress(self.tag) {
            return self.discard();
        }
        let value = self.value.take().expect("claimed ingress value");
        let inserted = match self.target {
            AdmissionTarget::Action(action) => bindings.insert_ingress(action, value),
            AdmissionTarget::Route(route) => bindings.insert_route(route, value),
        };
        let payload = match inserted {
            Ok(payload) => payload,
            Err((ExecutionError::Capacity { .. }, value)) => return self.restore(value),
            Err((error, value)) => {
                self.value = Some(value);
                self.signal.latch(error);
                machine.fail(error);
                return Err(error);
            }
        };
        let reservation = self.reservation.expect("live ingress claim");
        let result = machine.publish_ingress_payload(self.gate, reservation, payload);
        if result.is_ok() {
            self.reservation = None;
        } else if let Err(error) = result {
            self.signal.latch(error);
        }
        result
    }
}

impl<G: IngressGate, F: FailureSignal> Drop for Claim<'_, G, F> {
    fn drop(&mut self) {
        if let Some(reservation) = self.reservation.take() {
            self.signal.latch(ExecutionError::Invocation);
            let _ = self.gate.with(|state| state.retire(reservation));
        }
        // The value drops after the gate closure and after terminal failure publication.
    }
}

#[cfg(test)]
mod test;
