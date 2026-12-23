//! Portable local-route publication and destination admission contracts.
use super::admission::{AcceptedState, AdmissionGate, AdmissionTarget, Reservation};
use crate::{
    error::AdmissionError,
    execution::{
        failure::FailureSignal,
        ingress::IngressGate,
        input::{InputError, InputRejection},
        timing::Clock,
    },
    time::ClockSample,
};
use crate::{error::ExecutionError, time::Tag};
use boomerang_runtime_types::image::*;
use core::{any::TypeId, time::Duration};

#[cfg(test)]
mod test;

/// Ordered local publication requested by the source machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoutePublicationKind {
    /// Terminal physical-route closure without logical progress authority.
    Seal,
    /// Retain an immutable lease for the destination. Physical routes assign their tag after reservation.
    Payload {
        /// Source port whose payload remains owned by the source machine.
        port: PortIndex,
        /// Fully transformed logical tag; physical routes use `None`.
        tag: Option<Tag>,
    },
    /// Ordered lower-bound evidence independent of payload queue capacity.
    Progress(
        #[doc = "Established source evidence, transformed once for this route."] RouteProgress,
    ),
}

/// Retained source obligation. Acceptance invalidates this epoch-qualified ticket.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoutePublication {
    /// Execution timeline that issued this ticket.
    pub(crate) epoch: crate::time::ExecutionEpoch,
    /// Source publication order within the epoch.
    pub(crate) sequence: u64,
    /// Outbound endpoint in the source schedule.
    pub(crate) route: RouteIndex,
    /// Payload or progress evidence for the destination.
    pub(crate) kind: RoutePublicationKind,
}
impl RoutePublication {
    /// Returns the source-local canonical outbound endpoint.
    pub fn route(self) -> RouteIndex {
        self.route
    }
    /// Returns the ordered source publication sequence.
    pub fn sequence(self) -> u64 {
        self.sequence
    }
    /// Returns the payload or progress obligation.
    pub fn kind(self) -> RoutePublicationKind {
        self.kind
    }
    /// Delivers this publication to a resolved inbound route in source sequence order.
    pub fn deliver<G: IngressGate, F: FailureSignal, C: Clock>(
        self,
        gate: &mut G,
        signal: &F,
        destination: RouteIndex,
        clock: &mut C,
        retain: impl FnOnce(PortIndex) -> Result<G::Value, ExecutionError>,
    ) -> Result<(), ExecutionError> {
        match self.kind {
            RoutePublicationKind::Seal => seal_route(gate, signal, destination, self.sequence),
            RoutePublicationKind::Progress(progress) => {
                publish_progress(gate, signal, destination, self.sequence, progress)
            }
            RoutePublicationKind::Payload { port, tag } => {
                let value = retain(port)?;
                let result = match tag {
                    Some(tag) => {
                        submit_logical(gate, signal, destination, self.sequence, tag, value)
                    }
                    None => submit_physical(gate, signal, destination, self.sequence, clock, value),
                };
                result.map_err(|rejected| match rejected.cause {
                    InputError::Failed(error)
                    | InputError::Clock(error)
                    | InputError::Payload(error) => error,
                    InputError::Admission(AdmissionError::StaleIdentity) => {
                        ExecutionError::StaleIdentity
                    }
                    InputError::Admission(error) => execution(error),
                })
            }
        }
    }
}

/// Bindings that expose only their route publisher between scheduler turns.
pub trait PublisherBinding {
    /// Platform adapter retained by the bindings.
    type Publisher;

    /// Borrow the adapter without exposing reactor state or payload storage.
    fn publisher_mut(&mut self) -> &mut Self::Publisher;
}

/// Compiler-selected destinations for outbound publications from a concrete payload pool.
pub trait RoutePublisher<T> {
    /// Transfers the ticket to its peer. Only payload tickets read the source port.
    fn publish<'a, C: Clock>(
        &mut self,
        ticket: RoutePublication,
        current: impl FnOnce(PortIndex) -> Result<&'a T, ExecutionError>,
        clock: &mut C,
    ) -> Result<(), ExecutionError>
    where
        T: 'a;
}

/// Unattached bindings cannot publish outbound tickets.
impl<T> RoutePublisher<T> for () {
    fn publish<'a, C: Clock>(
        &mut self,
        _: RoutePublication,
        _: impl FnOnce(PortIndex) -> Result<&'a T, ExecutionError>,
        _: &mut C,
    ) -> Result<(), ExecutionError>
    where
        T: 'a,
    {
        Err(ExecutionError::Invocation)
    }
}

/// Earliest possible payload evidence, independent of computational completion.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RouteProgress {
    /// No lower bound is available.
    Unknown,
    /// Future payloads cannot precede this exact tag.
    Earliest(#[doc = "Inclusive earliest possible future payload."] Tag),
    /// This endpoint cannot publish another payload.
    Sealed,
}
impl RouteProgress {
    /// Returns whether all future payloads must follow this tag.
    pub(crate) fn excludes(self, tag: Tag) -> bool {
        matches!(self, Self::Sealed) || matches!(self, Self::Earliest(first) if first > tag)
    }
}

/// Reserved per-endpoint control state. It never contains an application value.
pub(crate) struct RouteState {
    /// Lower bound on source tags before route delay.
    pub(crate) source_floor: Option<Tag>,
    /// Current evidence for the earliest possible payload.
    pub(crate) progress: RouteProgress,
    /// Last progress value selected for publication.
    pub(crate) sent: RouteProgress,
    /// Source sequence used to reject duplicate or stale arrivals.
    pub(crate) sequence: u64,
}
impl RouteState {
    /// Initializes logical progress from route delay and leaves physical progress unknown.
    pub(crate) fn new(route: &RouteImage<'_>) -> Self {
        let progress = if route.timing_domain() == TimingDomain::Logical {
            RouteProgress::Earliest(Tag::new(Duration::from_nanos(route.delay_nanos()), 0))
        } else {
            RouteProgress::Unknown
        };
        Self {
            progress,
            sent: progress,
            sequence: 0,
            source_floor: None,
        }
    }
}

/// Routes use explicit failure on saturation; no reaction waits for capacity.
fn execution(error: AdmissionError) -> ExecutionError {
    match error {
        AdmissionError::Capacity => ExecutionError::Capacity {
            resource: "route admissions",
        },
        AdmissionError::GenerationExhausted => ExecutionError::GenerationExhausted,
        AdmissionError::Timing => ExecutionError::Timing,
        _ => ExecutionError::Invocation,
    }
}

/// Applies ordered progress under the same gate as payload publication.
pub fn publish_progress<G: AdmissionGate, F: FailureSignal>(
    gate: &mut G,
    signal: &F,
    route: RouteIndex,
    sequence: u64,
    progress: RouteProgress,
) -> Result<(), ExecutionError> {
    publish_control(gate, signal, route, sequence, progress, false)
}

/// Publishes terminal route closure after every source payload obligation settles.
/// This operation supplies lifecycle evidence, including for physical routes.
pub fn seal_route<G: AdmissionGate, F: FailureSignal>(
    gate: &mut G,
    signal: &F,
    route: RouteIndex,
    sequence: u64,
) -> Result<(), ExecutionError> {
    publish_control(gate, signal, route, sequence, RouteProgress::Sealed, true)
}
/// Applies ordered progress or finality evidence at the destination gate.
fn publish_control<G: AdmissionGate, F: FailureSignal>(
    gate: &mut G,
    signal: &F,
    route: RouteIndex,
    sequence: u64,
    progress: RouteProgress,
    terminal: bool,
) -> Result<(), ExecutionError> {
    if let Some(error) = signal.failure() {
        return Err(error);
    }
    gate.with_acceptance(|state| {
        let row = state
            .image
            .enclave()
            .routes()
            .get(route)
            .ok_or(ExecutionError::Invocation)?;
        if row.direction() != RouteDirection::Inbound
            || (row.timing_domain() != TimingDomain::Logical && !terminal)
        {
            return Err(ExecutionError::Invocation);
        }
        let control = state.routes.get(route).ok_or(ExecutionError::Invocation)?;
        if sequence <= control.sequence || progress < control.progress {
            return Err(ExecutionError::StaleIdentity);
        }
        let revision = state.next_revision().map_err(execution)?;
        state.routes[route].progress = progress;
        state.routes[route].sequence = sequence;
        *state.revision = revision;
        Ok(())
    })?;
    signal.publish();
    Ok(())
}

/// Cancels an unpublished inbound route reservation on drop.
struct RouteGuard<'a, G: IngressGate, F: FailureSignal> {
    /// Destination gate that owns the reserved slot.
    gate: &'a mut G,
    /// Retains destination failures during transfer.
    signal: &'a F,
    /// Live token until publication or cancellation.
    reservation: Option<Reservation>,
    /// Inbound endpoint for the reserved payload.
    route: RouteIndex,
}
impl<'a, G: IngressGate, F: FailureSignal> RouteGuard<'a, G, F> {
    /// Checks the inbound timing domain and reserves destination capacity.
    fn reserve(
        gate: &'a mut G,
        signal: &'a F,
        route: RouteIndex,
        domain: TimingDomain,
    ) -> Result<Self, InputError> {
        if let Some(error) = signal.failure() {
            return Err(InputError::Failed(error));
        }
        let reservation = gate
            .with_acceptance(|state| {
                if *state.closed {
                    return Err(AdmissionError::Closed);
                }
                let row = state
                    .image
                    .enclave()
                    .routes()
                    .get(route)
                    .ok_or(AdmissionError::Destination)?;
                if row.direction() != RouteDirection::Inbound
                    || row.timing_domain() != domain
                    || state.routes.get(route).is_none()
                {
                    return Err(AdmissionError::Destination);
                }
                if state.routes[route].progress == RouteProgress::Sealed {
                    return Err(AdmissionError::Closed);
                }
                state.reserve_entry(AcceptedState::ReservedRoute {
                    route,
                    floor: *state.capture_floor,
                })
            })
            .map_err(|error| {
                signal
                    .failure()
                    .map_or(InputError::Admission(error), InputError::Failed)
            })?;
        Ok(Self {
            gate,
            signal,
            reservation: Some(reservation),
            route,
        })
    }

    /// Stages a value in source order or returns ownership on rejection.
    fn publish(
        mut self,
        sequence: u64,
        assigned: Result<Tag, ClockSample>,
        value: G::Value,
    ) -> Result<(), InputRejection<G::Value>> {
        if let Some(cause) = self.signal.failure() {
            return Err(InputRejection {
                cause: InputError::Failed(cause),
                value,
            });
        }
        let reservation = self.reservation.unwrap();
        let result = self.gate.with_ingress_acceptance(|state, values| {
            let checked = (|| {
                if reservation.id.epoch != state.epoch {
                    return Err(AdmissionError::StaleIdentity);
                }
                let entry = state.slots.get(reservation.id.slot)
                    .ok_or(AdmissionError::StaleIdentity)?;
                let Some(AcceptedState::ReservedRoute { route, floor }) = entry.state else {
                    return Err(AdmissionError::StaleIdentity);
                };
                if route != self.route || entry.generation != reservation.id.generation {
                    return Err(AdmissionError::StaleIdentity);
                }
                let control = &state.routes[route];
                if sequence <= control.sequence {
                    return Err(AdmissionError::StaleIdentity);
                }
                let tag = match assigned {
                    Ok(tag) => {
                        if state.route_floor(AdmissionTarget::Route(route))
                            .is_some_and(|floor| tag < floor)
                        {
                            return Err(AdmissionError::Timing);
                        }
                        if matches!(control.progress, RouteProgress::Sealed)
                            || matches!(control.progress, RouteProgress::Earliest(first) if tag < first)
                        {
                            return Err(AdmissionError::Timing);
                        }
                        if state.image.route_reactors(route).iter().any(|reactor| {
                            state.published_bound(*reactor).is_some_and(|bound| bound.covers(tag))
                        }) {
                            return Err(AdmissionError::Timing);
                        }
                        tag
                    }
                    Err(capture) => {
                        if capture.epoch != state.epoch {
                            return Err(AdmissionError::StaleIdentity);
                        }
                        if floor.is_some_and(|floor| capture.elapsed < floor.elapsed) {
                            return Err(AdmissionError::Timing);
                        }
                        let delay = Duration::from_nanos(
                            state.image.enclave().routes()[route].delay_nanos(),
                        );
                        let mut tag = Tag::new(
                            capture.elapsed.checked_add(delay).ok_or(AdmissionError::Timing)?, 0,
                        );
                        for previous in [*state.current, *state.last_native].into_iter().flatten() {
                            tag = tag.checked_after(previous).map_err(|_| AdmissionError::Timing)?;
                        }
                        for reactor in state.image.route_reactors(route) {
                            if let Some(bound) = state.published_bound(*reactor) {
                                tag = super::admission::after_bound(tag, bound)?;
                            }
                        }
                        state.route_floor(AdmissionTarget::Route(route))
                            .map_or(tag, |floor| tag.max(floor))
                    }
                };
                let slot = reservation.id.slot;
                if values.get(slot).is_none_or(Option::is_some) {
                    return Err(AdmissionError::StaleIdentity);
                }
                Ok((tag, slot, state.next_revision()?))
            })();
            match checked {
                Err(error) => Err(InputRejection {
                    cause: InputError::Admission(error), value,
                }),
                Ok((tag, slot, revision)) => {
                    values[slot] = Some(value);
                    state.replace(slot, Some(AcceptedState::Staged {
                        target: AdmissionTarget::Route(self.route), tag,
                    }));
                    state.routes[self.route].sequence = sequence;
                    if assigned.is_err() {
                        *state.last_native = Some(tag);
                    }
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
impl<G: IngressGate, F: FailureSignal> Drop for RouteGuard<'_, G, F> {
    fn drop(&mut self) {
        if let Some(reservation) = self.reservation.take() {
            let result = self.gate.with_acceptance(|state| {
                if reservation.id.epoch != state.epoch
                    || !state.slots.get(reservation.id.slot).is_some_and(|entry| {
                        entry.generation == reservation.id.generation
                            && matches!(entry.state, Some(AcceptedState::ReservedRoute { route, .. }) if route == self.route)
                    })
                {
                    return Ok(());
                }
                let revision = state.next_revision().map_err(execution)?;
                state.replace(reservation.id.slot, None);
                *state.outstanding -= 1;
                *state.revision = revision;
                Ok::<_, ExecutionError>(())
            });
            if let Err(error) = result {
                self.signal.latch(error);
            }
            self.signal.publish();
        }
    }
}

/// Accepts the source-transformed logical tag without applying route delay again.
pub fn submit_logical<G: IngressGate, F: FailureSignal>(
    gate: &mut G,
    signal: &F,
    route: RouteIndex,
    sequence: u64,
    tag: Tag,
    value: G::Value,
) -> Result<(), InputRejection<G::Value>> {
    let guard = match RouteGuard::reserve(gate, signal, route, TimingDomain::Logical) {
        Ok(guard) => guard,
        Err(cause) => return Err(InputRejection { cause, value }),
    };
    guard.publish(sequence, Ok(tag), value)
}

/// Reserves destination responsibility before sampling physical capture time.
pub fn submit_physical<G: IngressGate, F: FailureSignal, C: Clock>(
    gate: &mut G,
    signal: &F,
    route: RouteIndex,
    sequence: u64,
    clock: &mut C,
    value: G::Value,
) -> Result<(), InputRejection<G::Value>> {
    let guard = match RouteGuard::reserve(gate, signal, route, TimingDomain::Physical) {
        Ok(guard) => guard,
        Err(cause) => return Err(InputRejection { cause, value }),
    };
    let capture = match clock.sample() {
        Ok(capture) => capture,
        Err(error) => {
            return Err(InputRejection {
                cause: InputError::Clock(error),
                value,
            })
        }
    };
    guard.publish(sequence, Err(capture), value)
}

/// The local peer descriptor or the compiler-selected RTI route and owning member.
#[derive(Clone)]
enum Endpoint<'a> {
    /// Two local Enclaves exchange a lease of the same Rust type.
    Local {
        /// Destination or source endpoint in the peer Enclave.
        route: RouteImage<'a>,
        /// Both endpoints use the same concrete lease type.
        payload_types_match: bool,
    },
    /// The generated codec binds this member to a logical wire endpoint.
    Network {
        /// Expected local direction for this member.
        direction: RouteDirection,
        /// Stable route identity shared with the Enclave table.
        boundary: BoundaryId<'a>,
        /// Delay applied once by the source machine.
        delay_nanos: u64,
    },
}

/// Checked payload-type evidence and the paired canonical endpoint.
pub struct RouteBinding<'a> {
    /// Endpoint evidence for the selected transport.
    peer: Endpoint<'a>,
    /// Local registration also checks backing identity.
    peer_image: Option<EnclaveImageView<'a>>,
}

impl Clone for RouteBinding<'_> {
    fn clone(&self) -> Self {
        Self {
            peer: self.peer.clone(),
            peer_image: self.peer_image.as_ref().map(EnclaveImageView::reborrow),
        }
    }
}

impl<'a> RouteBinding<'a> {
    /// Records whether the source and destination payload types match.
    pub fn new<S: 'static, D: 'static>(
        image: &EnclaveImageView<'a>,
        endpoint: RouteIndex,
    ) -> Option<Self> {
        image.routes().get(endpoint).cloned().map(|peer| Self {
            peer: Endpoint::Local {
                route: peer,
                payload_types_match: TypeId::of::<S>() == TypeId::of::<D>(),
            },
            peer_image: Some(image.reborrow()),
        })
    }

    /// Bind a generated codec to a logical RTI route without a remote Enclave image.
    /// Local deployment registration still requires the peer's actual scheduler backing.
    pub fn network(
        image: &RtiImage<'a>,
        member: FederateIndex,
        route: RtiRouteIndex,
    ) -> Option<Self> {
        let row = image.routes().get(route)?;
        let direction = match (row.source() == member, row.target() == member) {
            (true, false) => RouteDirection::Outbound,
            (false, true) => RouteDirection::Inbound,
            _ => return None,
        };
        Some(Self {
            peer: Endpoint::Network {
                direction,
                boundary: *row.boundary_identity(),
                delay_nanos: row.delay_nanos(),
            },
            peer_image: None,
        })
    }

    /// Checks that the peer uses the selected Enclave's backing tables.
    pub(crate) fn matches_selected_peer(&self, peer: &EnclaveImageView<'_>) -> bool {
        self.peer_image
            .as_ref()
            .is_some_and(|image| image.same_backing(peer))
    }
    /// Checks the endpoint contract against the local route declaration.
    pub(crate) fn matches(&self, local: &RouteImage<'_>) -> bool {
        match &self.peer {
            Endpoint::Local {
                route: peer,
                payload_types_match,
            } => {
                *payload_types_match
                    && peer.boundary() == local.boundary()
                    && peer.direction() != local.direction()
                    && peer.timing_domain() == local.timing_domain()
                    && peer.delay_nanos() == local.delay_nanos()
            }
            Endpoint::Network {
                direction,
                boundary,
                delay_nanos,
            } => {
                *direction == local.direction()
                    && *boundary == local.boundary()
                    && *delay_nanos == local.delay_nanos()
                    && local.timing_domain() == TimingDomain::Logical
            }
        }
    }
}

/// Applies logical route delay exactly once, preserving every zero-delay microstep.
pub fn logical_tag(source: Tag, delay_nanos: u64) -> Result<Tag, ExecutionError> {
    if delay_nanos == 0 {
        return Ok(source);
    }
    Ok(Tag::new(
        source
            .offset()
            .checked_add(Duration::from_nanos(delay_nanos))
            .ok_or(ExecutionError::Timing)?,
        0,
    ))
}
