//! Native input reservations serialized with computational finality.
//!
//! Admission accepts external input into scheduler responsibility.
//! A reservation records a pending input obligation before its timestamp or payload has reached the machine.
//! A producer reserves bounded ingress capacity before it samples the capture timestamp.
//! It then publishes the timestamp and owned payload through the same gate, or cancels the unused reservation.
//! The reservation already constrains progress while the timestamp remains unknown.
//! The machine transfers accepted records into logical work through its accepted-record index.
//!
//! [`AdmissionGate`] serializes reservation changes, accepted-input removal, and finality publication.
//! That shared boundary prevents an input from entering a time interval after the machine proves that interval complete.
//! [`AdmissionExt`] supplies the shared `reserve`, `publish`, and `cancel` methods through a blanket implementation.
//! Gate adapters supply serialization through `with`; the extension keeps the admission protocol common to all adapters.
//! The gate and machine must use the same checked image, policy companions, and execution epoch.
//! A concurrent adapter must implement the same serialization contract as the cooperative [`DeterministicGate`].
//!
//! Successful publication invalidates its reservation token.
//! Rejected publication returns the input and leaves the reservation available for correction or cancellation.
//! No application callback or payload destruction belongs inside a gate closure.
//!
//! A native producer publishes into a physical action declared by the reactor model.
//! After assignment, the machine treats the input as an ordinary action event and follows that action's compiled reaction triggers.
//! This native-capture contract does not provide the timestamped coherent batches or source-frontier declarations of a cosimulation input service.
use crate::{
    error::{AdmissionError, ExecutionError},
    storage::{inline_table, AdmissionId, AdmissionSlot, Handle, InlineTable, PayloadHandle},
    time::{ClockSample, ExecutionEpoch, ProgressBound, Tag},
};

use boomerang_runtime_types::image::*;
use core::time::Duration;
use tinymap::TinyMapMut;

mod index;
#[cfg(feature = "hosted-storage")]
extern crate alloc;
#[cfg(feature = "hosted-storage")]
mod live;
#[cfg(feature = "hosted-storage")]
pub use live::LiveGate;

#[cfg(test)]
mod test;

/// Identity of one reserved ingress slot before timestamp publication.
///
/// The slot is reusable, but successful publication or cancellation invalidates this token.
/// Its private epoch and generation reject copied tokens after that slot changes ownership.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reservation {
    /// Epoch-qualified slot identity with a checked reuse generation.
    pub(crate) id: AdmissionId,
}

/// A captured physical input whose payload still belongs to its producer until publication succeeds.
///
/// The producer obtains a reservation before sampling `capture`.
/// Successful publication transfers the payload handle into admission state; rejection returns this whole input for correction or release.
#[derive(Debug)]
pub struct NativeInput {
    /// The reserved physical action.
    pub action: ActionIndex,
    /// Capture sample taken after reservation.
    pub capture: ClockSample,
    /// Owned concrete value identity.
    pub payload: PayloadHandle,
}

/// One reserved ingress slot before or after checked input publication.
pub(crate) enum AcceptedState {
    /// Route capacity reserved before physical capture.
    ReservedRoute {
        /// Canonical inbound endpoint.
        route: RouteIndex,
        /// Required minimum capture sample.
        floor: Option<ClockSample>,
    },
    /// Capacity reserved before any native timestamp is sampled.
    Reserved {
        /// Physical action that owns the reserved ingress capacity.
        action: ActionIndex,
        /// Minimum capture time required when the reservation was created.
        floor: Option<ClockSample>,
    },
    /// Published native input retained until transfer into canonical work.
    Accepted {
        /// Physical action that receives the published value.
        target: AdmissionTarget,
        /// Checked logical delivery tag assigned under the admission gate.
        tag: Tag,
        /// Owned payload retained until transfer into machine work.
        payload: PayloadHandle,
    },
    /// Typed value awaits transfer from ingress storage.
    Staged {
        /// Compiled physical destination.
        target: AdmissionTarget,
        /// Assigned destination tag.
        tag: Tag,
    },
    /// A worker owns the value, but canonical machine work does not own it yet.
    Claimed {
        /// Compiled physical destination.
        target: AdmissionTarget,
        /// Assigned destination tag retained through the transfer.
        tag: Tag,
    },
}

/// Canonical destination of an admitted value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AdmissionTarget {
    /// Physical action that receives a native input.
    Action(ActionIndex),
    /// Route that delivers a value to a destination port.
    Route(RouteIndex),
}

impl AdmissionTarget {
    /// Maps the admission destination to its scheduler event target.
    pub(crate) fn event(self) -> super::work::EventTarget {
        match self {
            Self::Action(action) => super::work::EventTarget::Action(action),
            Self::Route(route) => super::work::EventTarget::Port(route),
        }
    }
}

/// Reusable bounded ingress slot with stale-token protection.
#[derive(Default)]
pub(crate) struct AdmissionEntry {
    /// Reuse generation that rejects stale reservation tokens.
    pub(crate) generation: u64,
    /// Current reservation or accepted input, or an unused slot.
    pub(crate) state: Option<AcceptedState>,
    /// Next reusable slot in the free list.
    next_free: Option<AdmissionSlot>,
    /// Offsets in the tagged, staged and accepted heaps, in that order.
    positions: [Option<usize>; 3],
}

/// An exclusive view of the input obligations and publication floors shared with the machine.
///
/// A gate lends this state only for one serialized operation.
/// Reservation updates, accepted-record removal, capture floors, and finality publication must refer to this same canonical state.
pub struct AdmissionState<'a> {
    /// Exclusive access to the free list and tag-ordered heaps.
    indices: index::IndexState<'a>,
    /// Reserved endpoint control rows, independent of payload admission capacity.
    pub(crate) routes: TinyMapMut<'a, RouteIndex, super::routes::RouteState>,
    /// Validated descriptor and policy identity shared with the machine.
    pub(crate) image: &'a LocalScheduleView<'a>,
    /// Execution timeline shared by reservations, payloads, and samples.
    pub(crate) epoch: ExecutionEpoch,
    /// Bounded reservation and accepted-input records.
    pub(crate) slots: TinyMapMut<'a, AdmissionSlot, AdmissionEntry>,
    /// Committed computational bounds for each reactor.
    published: TinyMapMut<'a, ReactorIndex, Option<ProgressBound>>,
    /// Records whether any reactor has published a completion bound.
    has_publications: &'a mut bool,
    /// Checked revision that invalidates unfinished work and progress proofs.
    pub(crate) revision: &'a mut u64,
    /// Earliest capture sample permitted by published progress.
    pub(crate) capture_floor: &'a mut Option<ClockSample>,
    /// Highest observed machine tag retained as the native assignment floor.
    pub(crate) current: &'a mut Option<Tag>,
    /// Most recently assigned native tag used to serialize arrivals.
    pub(crate) last_native: &'a mut Option<Tag>,
    /// Number of occupied reservation and accepted-input slots.
    pub(crate) outstanding: &'a mut u32,
    /// Authorized lifecycle control has closed fresh admission.
    pub(crate) closed: &'a mut bool,
    /// Blocks fresh external inputs after a stop request.
    pub(crate) external_closed: &'a mut bool,
}

/// The shared serialization boundary between native producers and the machine owner.
///
/// Every reservation, publication, accepted-input transfer, and finality update uses the same gate state.
/// A platform implementation keeps each closure exclusive and bounded.
/// The machine returns before bindings invoke callbacks or release payload values.
/// Implementations must not invoke payload callbacks or wait inside `with`.
/// [`AdmissionExt`] supplies the native-input protocol automatically for every implementation.
pub trait AdmissionGate {
    /// Checks the immutable schedule identity and execution epoch.
    fn matches_schedule(&mut self, image: &LocalScheduleView<'_>, epoch: ExecutionEpoch) -> bool {
        self.with(|state| state.matches(image, epoch))
    }

    /// Returns the revision if this exclusive borrow prevents producer access and no reservation is outstanding.
    /// Shared gates use the default so the machine observes producer changes under serialization.
    fn exclusive_empty_revision(&self) -> Option<u64> {
        None
    }

    /// Executes one bounded exclusive state operation.
    fn with<R>(&mut self, operation: impl FnOnce(&mut AdmissionState<'_>) -> R) -> R;
    /// Serializes producer acceptance with platform lifecycle retirement.
    /// Ordinary machine operations use `with` and retain only the destination gate.
    fn with_acceptance<R>(&mut self, operation: impl FnOnce(&mut AdmissionState<'_>) -> R) -> R {
        self.with(operation)
    }
}

/// Borrow fixed admission storage for the duration of a generated run.
impl<G: AdmissionGate> AdmissionGate for &mut G {
    fn matches_schedule(&mut self, image: &LocalScheduleView<'_>, epoch: ExecutionEpoch) -> bool {
        (**self).matches_schedule(image, epoch)
    }
    fn exclusive_empty_revision(&self) -> Option<u64> {
        (**self).exclusive_empty_revision()
    }
    fn with<R>(&mut self, operation: impl FnOnce(&mut AdmissionState<'_>) -> R) -> R {
        (**self).with(operation)
    }
    fn with_acceptance<R>(&mut self, operation: impl FnOnce(&mut AdmissionState<'_>) -> R) -> R {
        (**self).with_acceptance(operation)
    }
}

/// The shared native-input protocol available on every admission gate.
///
/// Producers reserve capacity before sampling a capture timestamp.
/// They then publish the captured input or cancel the unused reservation.
/// Each operation enters [`AdmissionGate::with`] once and uses the same canonical admission state.
/// The blanket implementation fixes this protocol for all gate adapters; adapters implement only the serialization hook.
/// Callback execution, timestamp sampling, and payload destruction remain outside these operations.
pub trait AdmissionExt: AdmissionGate {
    /// Closes fresh admission without removing previously accepted obligations.
    fn close(&mut self) -> Result<(), AdmissionError> {
        self.with_acceptance(|state| {
            if !*state.closed {
                let next = state.next_revision()?;
                *state.closed = true;
                *state.revision = next;
            }
            Ok(())
        })
    }

    /// Closes fresh external reservations while retaining internal route settlement.
    fn close_external(&mut self) -> Result<(), AdmissionError> {
        self.with_acceptance(|state| {
            if !*state.external_closed {
                let next = state.next_revision()?;
                *state.external_closed = true;
                *state.revision = next;
            }
            Ok(())
        })
    }

    /// Reads the checked revision for lifecycle acceptance validation.
    fn revision(&mut self) -> u64 {
        self.with(|state| *state.revision)
    }

    /// Counts reserved, ready, and claimed ingress obligations.
    fn outstanding(&mut self) -> u32 {
        self.with(|state| *state.outstanding)
    }

    /// Reserves one bounded native ingress slot before capture-time sampling.
    ///
    /// A successful reservation becomes a progress obligation even though its final timestamp is not yet known.
    /// The producer next samples the execution clock and calls [`Self::publish`], or calls [`Self::cancel`] without publishing.
    /// Closed admission, an invalid physical destination, exhausted capacity, or retired generations reject the reservation.
    fn reserve(&mut self, action: ActionIndex) -> Result<Reservation, AdmissionError> {
        self.with_acceptance(|state| {
            if *state.closed || *state.external_closed {
                return Err(AdmissionError::Closed);
            }
            if !state
                .image
                .enclave()
                .actions()
                .get(action)
                .is_some_and(|a| {
                    matches!(
                        a.timing(),
                        ActionTiming::Standard {
                            domain: TimingDomain::Physical,
                            ..
                        }
                    )
                })
            {
                return Err(AdmissionError::Destination);
            }
            state.reserve_entry(AcceptedState::Reserved {
                action,
                floor: *state.capture_floor,
            })
        })
    }

    /// Validates and publishes a captured native input under the admission gate.
    ///
    /// The reservation, input action, execution epoch, and capture floor must agree.
    /// Tag assignment also follows current execution, prior native assignment, and published computational bounds.
    /// Success transfers payload ownership and invalidates the token; rejection returns the input and keeps the reservation.
    fn publish(
        &mut self,
        reservation: Reservation,
        record: NativeInput,
    ) -> Result<(), (AdmissionError, NativeInput)> {
        self.with_acceptance(|state| {
            let checked = (|| {
                if record.payload.epoch() != state.epoch {
                    return Err(AdmissionError::Timing);
                }
                let tag = state.assign(reservation, record.action, record.capture)?;
                Ok((tag, state.next_revision()?))
            })();
            match checked {
                Err(error) => Err((error, record)),
                Ok((tag, revision)) => {
                    state.replace(
                        reservation.id.slot,
                        Some(AcceptedState::Accepted {
                            target: AdmissionTarget::Action(record.action),
                            tag,
                            payload: record.payload,
                        }),
                    );
                    *state.last_native = Some(tag);
                    *state.revision = revision;
                    Ok(())
                }
            }
        })
    }

    /// Releases an unpublished reservation and invalidates its token under the shared gate.
    ///
    /// Use it when the producer abandons capture or cannot correct a rejected publication.
    /// It does not cancel an already accepted input or undo committed progress restrictions.
    fn cancel(&mut self, reservation: Reservation) -> Result<(), AdmissionError> {
        self.with_acceptance(|state| {
            state.reserved(reservation)?;
            let revision = state.next_revision()?;
            state.replace(reservation.id.slot, None);
            *state.outstanding -= 1;
            *state.revision = revision;
            Ok(())
        })
    }
}

impl<G: AdmissionGate + ?Sized> AdmissionExt for G {}

/// Runtime-owned admission metadata for cooperative or platform-serialized execution.
///
/// `N` bounds ingress slots and `R` bounds the complete reactor-publication domain.
/// `RT` bounds endpoint control rows. Its zero default preserves callers without routes.
/// Construction retains the checked image and execution epoch used for machine identity validation.
/// A hosted concurrent adapter must supply equivalent serialization rather than sharing this value without coordination.
pub struct AdmissionBacking<'i, const N: usize, const R: usize, const RT: usize = 0> {
    /// Fixed storage for the free list and tag-ordered heaps.
    indices: index::Indices<N>,
    /// Fixed endpoint progress and source-order control state.
    routes: InlineTable<RouteIndex, super::routes::RouteState, RT>,
    /// Validated descriptor and policy identity shared with the machine.
    image: LocalScheduleView<'i>,
    /// Execution timeline shared by reservations, payloads, and samples.
    epoch: ExecutionEpoch,
    /// Bounded reservation and accepted-input records.
    slots: InlineTable<AdmissionSlot, AdmissionEntry, N>,
    /// Committed computational bounds for each reactor.
    published: InlineTable<ReactorIndex, Option<ProgressBound>, R>,
    /// Records whether any reactor has published a completion bound.
    has_publications: bool,
    /// Checked revision that invalidates unfinished work and progress proofs.
    revision: u64,
    /// Earliest capture sample permitted by published progress.
    capture_floor: Option<ClockSample>,
    /// Highest observed machine tag retained as the native assignment floor.
    current: Option<Tag>,
    /// Most recently assigned native tag used to serialize arrivals.
    last_native: Option<Tag>,
    /// Number of occupied reservation and accepted-input slots.
    outstanding: u32,
    /// Authorized lifecycle control has closed fresh admission.
    closed: bool,
    /// Blocks fresh external inputs after a stop request.
    external_closed: bool,
}

/// Cooperative access to runtime-owned admission backing.
pub type DeterministicGate<'i, const N: usize, const R: usize, const RT: usize = 0> =
    AdmissionBacking<'i, N, R, RT>;

impl<'i, const N: usize, const R: usize, const RT: usize> AdmissionBacking<'i, N, R, RT> {
    /// Checks capacities before creating any admission slots.
    pub fn new(
        image: LocalScheduleView<'i>,
        epoch: ExecutionEpoch,
    ) -> Result<Self, ExecutionError> {
        if !image.enclave().routes().is_empty() && image.route_schedule().is_none() {
            return Err(ExecutionError::Invocation);
        }
        let len = image.local().capacities.admissions as usize;
        if len > N {
            return Err(ExecutionError::Capacity {
                resource: "admissions",
            });
        }
        let mut slots = inline_table(len, |_| AdmissionEntry::default())?;
        let indices = index::Indices::new(&mut slots.as_mut());
        Ok(Self {
            indices,
            routes: inline_table(image.enclave().routes().len(), |key| {
                super::routes::RouteState::new(&image.enclave().routes()[key])
            })?,
            has_publications: false,
            published: inline_table(image.enclave().reactors().len(), |_| None)?,
            slots,
            image,
            epoch,
            revision: 0,
            capture_floor: None,
            current: None,
            last_native: None,
            outstanding: 0,
            closed: false,
            external_closed: false,
        })
    }
}

impl<const N: usize, const R: usize, const RT: usize> AdmissionGate
    for AdmissionBacking<'_, N, R, RT>
{
    #[inline]
    fn matches_schedule(&mut self, image: &LocalScheduleView<'_>, epoch: ExecutionEpoch) -> bool {
        self.epoch == epoch && self.image.same_backing(image)
    }

    #[inline]
    fn exclusive_empty_revision(&self) -> Option<u64> {
        (self.outstanding == 0).then_some(self.revision)
    }

    /// Executes one bounded exclusive operation on the canonical admission state.
    #[inline]
    fn with<T>(&mut self, operation: impl FnOnce(&mut AdmissionState<'_>) -> T) -> T {
        operation(&mut AdmissionState {
            indices: self.indices.view(),
            routes: self.routes.as_mut(),
            image: &self.image,
            epoch: self.epoch,
            slots: self.slots.as_mut(),
            published: self.published.as_mut(),
            has_publications: &mut self.has_publications,
            revision: &mut self.revision,
            capture_floor: &mut self.capture_floor,
            current: &mut self.current,
            last_native: &mut self.last_native,
            outstanding: &mut self.outstanding,
            closed: &mut self.closed,
            external_closed: &mut self.external_closed,
        })
    }
}

impl AdmissionState<'_> {
    /// Returns the most recent bound committed for this reactor.
    pub(crate) fn published_bound(&self, reactor: ReactorIndex) -> Option<ProgressBound> {
        self.published[reactor]
    }

    /// Advances one reactor's finality.
    pub(crate) fn publish_bound(
        &mut self,
        reactor: ReactorIndex,
        bound: ProgressBound,
    ) -> ProgressBound {
        let bound = self.published[reactor].map_or(bound, |old| old.max(bound));
        self.published[reactor] = Some(bound);
        *self.has_publications = true;
        bound
    }

    /// Returns reactor order for stop assignment. Empty publication tables need no scan.
    pub(crate) fn stop_reactors(&self) -> tinymap::Keys<ReactorIndex> {
        if *self.has_publications {
            self.published.keys()
        } else {
            tinymap::Keys::empty()
        }
    }

    /// Assigns stop after all reactor bounds while the admission gate is held.
    pub(crate) fn stop_after_published(&self, base: Tag) -> Result<Tag, ExecutionError> {
        self.stop_reactors()
            .try_fold(base, |tag, reactor| self.stop_after_reactor(tag, reactor))
    }

    /// Advances stop beyond one reactor's published bound.
    pub(crate) fn stop_after_reactor(
        &self,
        tag: Tag,
        reactor: ReactorIndex,
    ) -> Result<Tag, ExecutionError> {
        self.published_bound(reactor).map_or(Ok(tag), |bound| {
            after_bound(tag, bound).map_err(|_| ExecutionError::Timing)
        })
    }

    /// Excludes fresh producer acceptance under a platform's deployment lifecycle interlock.
    ///
    /// This hook leaves the admission revision unchanged.
    /// The coordinator publishes the corresponding lifecycle revision before it releases that interlock.
    /// Standalone callers use [`AdmissionExt::close_external`] for closure with an admission revision change.
    /// Existing reservations and worker-side cleanup retain their ordinary admission operations.
    pub fn exclude_external(&mut self) {
        *self.external_closed = true;
    }

    /// Returns `(revision, outstanding)` from the same destination-gate operation.
    ///
    /// Deployment control uses both values to validate a retained idle candidate.
    /// The count includes reserved, accepted, staged, and claimed ingress records.
    pub fn evidence(&self) -> (u64, u32) {
        (*self.revision, *self.outstanding)
    }

    /// Returns the compiled capacity shared by reservations and accepted ingress obligations.
    /// Platform transports use this limit for their setup-allocated buffers; it grants no additional payload capacity.
    pub fn capacity(&self) -> usize {
        self.slots.len()
    }

    /// Allocates one free slot without scanning occupied or retired records.
    #[inline]
    pub(crate) fn reserve_entry(
        &mut self,
        state: AcceptedState,
    ) -> Result<Reservation, AdmissionError> {
        if !self.indices.has_free() {
            return Err(if (*self.outstanding as usize) < self.slots.len() {
                AdmissionError::GenerationExhausted
            } else {
                AdmissionError::Capacity
            });
        }
        let revision = self.next_revision()?;
        let slot = self
            .indices
            .allocate(&mut self.slots)
            .expect("available admission slot");
        let generation = self.slots[slot]
            .generation
            .checked_add(1)
            .ok_or(AdmissionError::GenerationExhausted)?;
        self.slots[slot].generation = generation;
        self.replace(slot, Some(state));
        *self.outstanding += 1;
        *self.revision = revision;
        Ok(Reservation {
            id: Handle {
                epoch: self.epoch,
                slot,
                generation,
            },
        })
    }

    /// Updates state and all ordered indices under the canonical admission gate.
    #[inline]
    pub(crate) fn replace(
        &mut self,
        slot: AdmissionSlot,
        state: Option<AcceptedState>,
    ) -> Option<AcceptedState> {
        self.indices.replace(&mut self.slots, slot, state)
    }

    /// Returns the earliest staged, claimed, or accepted obligation.
    #[inline]
    pub(crate) fn first_tagged(&self) -> Option<(Tag, AdmissionSlot)> {
        self.indices.first_tagged()
    }
    /// Returns the earliest typed value available for worker transfer.
    #[inline]
    pub(crate) fn first_staged(&self) -> Option<(Tag, AdmissionSlot)> {
        self.indices.first_staged()
    }
    /// Returns the earliest payload handle available for machine transfer.
    #[inline]
    pub(crate) fn first_accepted(&self) -> Option<(Tag, AdmissionSlot)> {
        self.indices.first_accepted()
    }

    /// Validates capture evidence and computes the native tag under the canonical gate.
    pub(crate) fn assign(
        &self,
        reservation: Reservation,
        action: ActionIndex,
        capture: ClockSample,
    ) -> Result<Tag, AdmissionError> {
        let (reserved_action, floor) = self.reserved(reservation)?;
        if reserved_action != action {
            return Err(AdmissionError::Destination);
        }

        if capture.epoch != self.epoch || floor.is_some_and(|f| capture.elapsed < f.elapsed) {
            return Err(AdmissionError::Timing);
        }
        let ActionTiming::Standard {
            min_delay_nanos, ..
        } = *self.image.enclave().actions()[action].timing()
        else {
            return Err(AdmissionError::Destination);
        };
        let mut tag = Tag::new(
            capture
                .elapsed
                .checked_add(Duration::from_nanos(min_delay_nanos))
                .ok_or(AdmissionError::Timing)?,
            0,
        );
        for previous in [*self.current, *self.last_native].into_iter().flatten() {
            tag = tag
                .checked_after(previous)
                .map_err(|_| AdmissionError::Timing)?;
        }
        for reactor in self.image.action_dependants(action) {
            if let Some(bound) = self.published[*reactor] {
                tag = after_bound(tag, bound)?;
            }
        }
        Ok(self
            .route_floor(AdmissionTarget::Action(action))
            .map_or(tag, |floor| tag.max(floor)))
    }

    /// Returns committed source evidence applicable to this new admission.
    pub(crate) fn route_floor(&self, target: AdmissionTarget) -> Option<Tag> {
        self.routes
            .iter()
            .filter_map(|(route, state)| {
                let applies = match target {
                    AdmissionTarget::Action(action) => self
                        .image
                        .route_actions(route)
                        .binary_search(&action)
                        .is_ok(),
                    AdmissionTarget::Route(inbound) => self
                        .image
                        .route_upstream(route)
                        .binary_search(&inbound)
                        .is_ok(),
                };
                applies.then_some(state.source_floor).flatten()
            })
            .max()
    }

    /// Calculates the next admission revision or reports exhaustion.
    pub(crate) fn next_revision(&self) -> Result<u64, AdmissionError> {
        self.revision
            .checked_add(1)
            .ok_or(AdmissionError::GenerationExhausted)
    }
    /// Validates reservation epoch, generation, and reserved state before publication.
    pub(crate) fn reserved(
        &self,
        reservation: Reservation,
    ) -> Result<(ActionIndex, Option<ClockSample>), AdmissionError> {
        if reservation.id.epoch != self.epoch {
            return Err(AdmissionError::StaleIdentity);
        }
        let entry = self
            .slots
            .get(reservation.id.slot)
            .filter(|e| e.generation == reservation.id.generation)
            .ok_or(AdmissionError::StaleIdentity)?;
        match entry.state {
            Some(AcceptedState::Reserved { action, floor }) => Ok((action, floor)),
            _ => Err(AdmissionError::StaleIdentity),
        }
    }
    /// Retains the highest observed machine tag as the native assignment floor.
    #[inline]
    pub(crate) fn note_current(&mut self, tag: Option<Tag>) {
        if let Some(tag) = tag {
            *self.current = Some(self.current.map_or(tag, |old| old.max(tag)));
        }
    }
    /// Checks the execution epoch and exact borrowed descriptor and policy identity.
    pub(crate) fn matches(&self, image: &LocalScheduleView<'_>, epoch: ExecutionEpoch) -> bool {
        self.epoch == epoch && self.image.same_backing(image)
    }
    /// Cancels one occupied ingress slot and returns its payload for external release.
    pub(crate) fn discard(
        &mut self,
        slot: AdmissionSlot,
    ) -> Result<Option<PayloadHandle>, ExecutionError> {
        let Some(_) = self.slots.get(slot) else {
            return Ok(None);
        };
        if matches!(
            self.slots[slot].state,
            None | Some(AcceptedState::Staged { .. } | AcceptedState::Claimed { .. })
        ) {
            return Ok(None);
        }
        let revision = self
            .next_revision()
            .map_err(|_| ExecutionError::GenerationExhausted)?;
        let old = self.replace(slot, None);
        *self.revision = revision;
        *self.outstanding -= 1;
        Ok(match old {
            Some(AcceptedState::Accepted { payload, .. }) => Some(payload),
            _ => None,
        })
    }
    /// Claims one accepted input while retaining its admission obligation.
    pub(crate) fn take(
        &mut self,
        slot: AdmissionSlot,
    ) -> Result<Option<(Reservation, AdmissionTarget, Tag, PayloadHandle)>, ExecutionError> {
        let Some(_) = self.slots.get(slot) else {
            return Ok(None);
        };
        if !matches!(self.slots[slot].state, Some(AcceptedState::Accepted { .. })) {
            return Ok(None);
        }
        let next = self
            .next_revision()
            .map_err(|_| ExecutionError::GenerationExhausted)?;
        let (target, tag) = match self.slots[slot].state.as_ref().unwrap() {
            AcceptedState::Accepted { target, tag, .. } => (*target, *tag),
            _ => unreachable!(),
        };
        let Some(AcceptedState::Accepted { payload, .. }) =
            self.replace(slot, Some(AcceptedState::Claimed { target, tag }))
        else {
            unreachable!()
        };
        *self.revision = next;
        let reservation = Reservation {
            id: Handle {
                epoch: self.epoch,
                slot,
                generation: self.slots[slot].generation,
            },
        };
        Ok(Some((reservation, target, tag, payload)))
    }

    /// Validates a worker claim before canonical transfer or terminal cleanup.
    pub(crate) fn claimed(
        &self,
        reservation: Reservation,
    ) -> Result<(AdmissionTarget, Tag), ExecutionError> {
        let entry = self
            .slots
            .get(reservation.id.slot)
            .filter(|entry| {
                reservation.id.epoch == self.epoch && entry.generation == reservation.id.generation
            })
            .ok_or(ExecutionError::StaleIdentity)?;
        match entry.state {
            Some(AcceptedState::Claimed { target, tag }) => Ok((target, tag)),
            _ => Err(ExecutionError::StaleIdentity),
        }
    }

    /// Retires a claim after machine ownership or explicit terminal failure.
    pub(crate) fn retire(&mut self, reservation: Reservation) -> Result<(), ExecutionError> {
        self.claimed(reservation)?;
        let revision = self
            .next_revision()
            .map_err(|_| ExecutionError::GenerationExhausted)?;
        self.replace(reservation.id.slot, None);
        *self.outstanding -= 1;
        *self.revision = revision;
        Ok(())
    }
}

/// Assigns a checked tag strictly after the supplied complete-tag or complete-time bound.
pub(crate) fn after_bound(tag: Tag, bound: ProgressBound) -> Result<Tag, AdmissionError> {
    if !bound.covers(tag) {
        return Ok(tag);
    }
    match bound {
        ProgressBound::ThroughTag(previous) => tag
            .checked_after(previous)
            .map_err(|_| AdmissionError::Timing),
        ProgressBound::ThroughTime(time) => Ok(Tag::new(
            time.checked_add(Duration::from_nanos(1))
                .ok_or(AdmissionError::Timing)?,
            0,
        )),
    }
}
