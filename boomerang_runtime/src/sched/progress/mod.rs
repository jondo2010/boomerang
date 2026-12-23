//! Reactor-scoped computational finality and passive completion results.
//!
//! An empty event queue does not prove completion.
//! An invocation can still be active, an admission reservation can lack its timestamp, or a physical source can admit more work.
//! The machine advances a bounded proof cursor over those obligations and the compiled affected-reactor projections.
//! Each reactor receives only the constraints of work that can affect it.
//!
//! The cursor retains the admission revision observed before its scan.
//! Publication checks that revision inside the admission gate and updates both admission and reactor progress evidence there.
//! A changed revision invalidates the scan instead of publishing an obsolete bound.
//! A scan with unresolved reservations can finish without a publishable candidate.
//!
//! [`crate::sched::machine::Machine::completion`] passively reads already established evidence.
//! It does not advance a proof or restrict future input admission.
//! Completion also requires resolved applicable external effects; computational finality alone does not establish device commitment.
//! [`CompletionScope`] selects the requested reactor boundary or the whole Enclave.
//!
//! A reactor's finality can depend on reactions in another reactor when compiled action or port paths can affect it.
//! The compiler supplies those affected-reactor projections; a queue entry alone does not list its complete causal reach.
//! External effects retain a different ownership boundary: an unrelated reactor's device operation does not become this reactor's direct effect.
//!
//! For future cosimulation observation, the requested communication bound refers to this established model-time evidence.
//! A selected clock reaching that time does not establish finality by itself.
//! Proof through an empty interval needs no synthetic timer, output command, or dummy reaction.

use super::{
    admission::{AcceptedState, AdmissionGate},
    machine::Terminal,
    work::*,
};
use crate::storage::{
    scheduler::{CommandJournal, EventQueue, StorageParts},
    AdmissionSlot,
};
use crate::{
    error::ExecutionError,
    time::{ClockSample, ProgressBound, Tag},
};

use super::admission::AdmissionTarget;
use super::routes::{logical_tag, RouteProgress};
use boomerang_runtime_types::image::*;
use core::time::Duration;

#[cfg(test)]
mod test;

/// The reactor boundary requested by a passive completion query.
///
/// A reactor scope combines work that can affect that reactor with external operations owned directly by it.
/// An Enclave query requires each reactor's applicable evidence; unrelated reactors do not merge their effect ownership.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompletionScope {
    /// All reactors in this Enclave.
    Enclave,
    /// One checked reactor domain member.
    Reactor(
        #[doc = "Checked reactor whose computation and direct effects define the scope."]
        ReactorIndex,
    ),
}

/// The result of reading established computation and applicable effect evidence through a requested bound.
///
/// `Pending` does not request new progress publication or change native admission.
/// Failure and cancellation remain explicit results instead of being treated as successful completion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Completion {
    /// Applicable work, input exclusion, or effects remain unresolved.
    Pending,
    /// Computation and applicable effects finished through the bound.
    Complete,
    /// The execution has a retained failure cause.
    Failed(#[doc = "First retained execution failure."] ExecutionError),
    /// Authorized cancellation ended this scope.
    Canceled(#[doc = "Authorized terminal cancellation result."] Terminal),
}

/// A snapshot of machine-owned obligations supplied to one progress accounting step.
///
/// The machine derives it from current work, active invocation, startup state, and accepted clock evidence.
/// The cursor combines these facts with queued events, admission records, and compiled dependant projections.
pub(crate) struct ProgressFacts {
    /// A previously accepted stop still permits applicable shutdown output.
    pub stop: Option<Tag>,
    /// Shutdown callbacks have started and are represented by canonical work.
    pub shutdown_started: bool,
    /// Maximum bound currently available from canonical local work.
    pub horizon: ProgressBound,
    /// Accepted physical sample used to exclude future native arrivals.
    pub sample: Option<ClockSample>,
    /// Initial activation or startup scheduling remains incomplete.
    pub startup: bool,
    /// Action whose propagation or timer recurrence remains incomplete.
    pub pending_action: Option<ActionIndex>,
    /// Logical tag whose ready reactions still require accounting.
    pub current: Option<Tag>,
}

/// The proof cursor's next obligation family for its current reactor.
///
/// Typed reaction, admission, and action cursors traverse fixed dense domains.
/// Event positions remain numeric because heap maintenance can reorder occupied positions.
enum Stage {
    /// Inspect one relevant inbound endpoint's lower-bound evidence.
    Routes(Option<RouteIndex>),
    /// Initialize the current reactor's conservative progress candidate.
    Begin,
    /// Constrain progress with one queued event that affects this reactor.
    Events(#[doc = "Next queued event index to inspect."] usize),
    /// Constrain progress with one ready reaction that affects this reactor.
    Reactions(
        #[doc = "Next typed reaction key, or no further representable key."] Option<ReactionIndex>,
    ),
    /// Constrain progress with one reservation or accepted native input.
    Admissions(
        #[doc = "Next typed admission slot, or no further representable slot."]
        Option<AdmissionSlot>,
    ),
    /// Exclude future native arrivals through the accepted clock sample.
    Future(#[doc = "Next typed action key, or no further representable key."] Option<ActionIndex>),
    /// Publish the candidate only if the admission revision remains unchanged.
    Commit,
}

/// A machine-owned continuation that attempts finality for each reactor in the checked image.
///
/// It visits queued work, ready reactions, reservations, accepted input, and future physical admission in separate units.
/// A candidate remains absent when the inspected obligations permit no safe bound.
/// Commit validates the original admission revision and publishes to both canonical progress locations atomically.
pub(crate) struct ProgressCursor {
    /// Reactor whose bound is under inspection. `None` marks a completed scan.
    target: ProofTarget,
    /// Earliest applicable work, distinct from finite computational completion.
    earliest: RouteProgress,
    /// Source floor committed during this bounded scan.
    committed_floor: Option<Tag>,
    /// Next bounded proof operation for the current reactor.
    stage: Stage,
    /// Conservative bound after all obligations inspected so far.
    candidate: Option<ProgressBound>,
    /// Admission revision that must remain unchanged before publication.
    revision: u64,
}

/// Current subject of the bounded progress scan.
#[derive(Clone, Copy)]
enum ProofTarget {
    /// Next reactor to check for computational completion.
    Reactor(Option<ReactorIndex>),
    /// Next endpoint to check for future payloads.
    Route(Option<RouteIndex>),
    /// The cursor has exhausted both domains.
    Done,
}

/// Finds the greatest progress interval that leaves an unresolved tag outside its proof.
///
/// A positive microstep permits the preceding tag at the same offset.
/// Microstep zero requires an earlier whole-time bound; tag zero has no representable predecessor and returns `None`.
pub(crate) fn before(tag: Tag) -> Option<ProgressBound> {
    if tag.microstep() > 0 {
        Some(ProgressBound::ThroughTag(Tag::new(
            tag.offset(),
            tag.microstep() - 1,
        )))
    } else {
        tag.offset()
            .checked_sub(Duration::from_nanos(1))
            .map(ProgressBound::ThroughTime)
    }
}

impl ProgressCursor {
    /// Starts the first reactor proof with the revision accepted by the machine's ingress scan.
    ///
    /// The cursor retains only continuation state; each step borrows current work and admission evidence again.
    pub fn new(revision: u64) -> Self {
        Self {
            target: ProofTarget::Reactor(Some(ReactorIndex::new(0))),
            earliest: RouteProgress::Unknown,
            committed_floor: None,
            stage: Stage::Begin,
            candidate: None,
            revision,
        }
    }
    /// Checks whether admission publication or cancellation invalidated this unfinished scan.
    pub fn invalidated<G: AdmissionGate>(&self, gate: &mut G) -> bool {
        gate.with(|s| *s.revision != self.revision)
    }

    /// Reduces the candidate bound to exclude the supplied unresolved tag.
    fn constrain(&mut self, tag: Tag) {
        self.earliest = self.earliest.min(RouteProgress::Earliest(tag));
        self.candidate = match (self.candidate, before(tag)) {
            (Some(a), Some(b)) => Some(a.min(b)),
            _ => None,
        };
    }

    /// Returns the committed source tag floor for later stop decisions.
    pub(crate) fn committed_source_floor(&self) -> Option<Tag> {
        self.committed_floor
    }

    /// Advances one proof operation for the current typed reactor key.
    ///
    /// Returns true only after every reactor has completed its scan.
    /// A completed reactor scan need not publish a bound when its candidate is absent.
    /// The machine checks invalidation before subsequent calls and restarts ingress if admission changed.
    pub(crate) fn step<G: AdmissionGate, Q: EventQueue + ?Sized, J: CommandJournal + ?Sized>(
        &mut self,
        image: &LocalScheduleView<'_>,
        parts: &mut StorageParts<'_, Q, J>,
        gate: &mut G,
        facts: ProgressFacts,
    ) -> Result<bool, ExecutionError> {
        let (reactor, route) = match self.target {
            ProofTarget::Reactor(Some(key)) if image.enclave().reactors().get(key).is_some() => {
                (Some(key), None)
            }
            ProofTarget::Reactor(_) => {
                self.target = ProofTarget::Route(Some(RouteIndex::new(0)));
                return Ok(false);
            }
            ProofTarget::Route(Some(key)) if image.enclave().routes().get(key).is_some() => {
                let row = &image.enclave().routes()[key];
                if row.direction() != RouteDirection::Outbound
                    || row.timing_domain() != TimingDomain::Logical
                {
                    self.target =
                        ProofTarget::Route(key.as_u32().checked_add(1).map(RouteIndex::new));
                    return Ok(false);
                }
                (None, Some(key))
            }
            _ => {
                self.target = ProofTarget::Done;
                return Ok(true);
            }
        };
        let affects_action = |a| {
            reactor.map_or_else(
                || {
                    image
                        .route_actions(route.unwrap())
                        .binary_search(&a)
                        .is_ok()
                },
                |reactor| image.action_dependants(a).binary_search(&reactor).is_ok(),
            )
        };
        let affects_reaction = |r| {
            reactor.map_or_else(
                || {
                    image
                        .route_reactions(route.unwrap())
                        .binary_search(&r)
                        .is_ok()
                },
                |reactor| image.reaction_dependants(r).binary_search(&reactor).is_ok(),
            )
        };
        let affects_route = |incoming| {
            reactor.map_or_else(
                || {
                    image
                        .route_upstream(route.unwrap())
                        .binary_search(&incoming)
                        .is_ok()
                },
                |reactor| {
                    image
                        .route_reactors(incoming)
                        .binary_search(&reactor)
                        .is_ok()
                },
            )
        };
        let affects_target = |target| match target {
            AdmissionTarget::Action(action) => affects_action(action),
            AdmissionTarget::Route(route) => affects_route(route),
        };
        match self.stage {
            Stage::Begin => {
                self.candidate = Some(facts.horizon);
                self.earliest = RouteProgress::Sealed;

                if facts.startup {
                    self.candidate = None;
                    self.earliest = RouteProgress::Earliest(Tag::ZERO);
                }
                if route.is_some_and(|route| image.route_schedule().unwrap().routes[route].shutdown)
                    && !facts.shutdown_started
                {
                    if let Some(stop) = facts.stop {
                        self.constrain(stop);
                    }
                }
                if facts.pending_action.is_some_and(affects_action) {
                    if let Some(tag) = facts.current {
                        self.constrain(tag);
                    }
                }
                self.stage = Stage::Events(0);
            }
            Stage::Events(index) => {
                if let Some(event) = parts.events.at(index) {
                    let affects = match event.target {
                        EventTarget::Port(route) => affects_route(route),
                        EventTarget::LocalPort(_) => true,
                        EventTarget::Action(a) => affects_action(a),
                        EventTarget::Reaction { reaction, .. } => affects_reaction(reaction),
                    };
                    if affects {
                        self.constrain(event.tag);
                    }
                    self.stage = Stage::Events(index + 1);
                } else {
                    self.stage = Stage::Reactions(Some(ReactionIndex::new(0)));
                }
            }
            Stage::Reactions(index) => {
                if let Some(reaction) =
                    index.filter(|key| image.enclave().reactions().get(*key).is_some())
                {
                    let reactor = image.enclave().reactions()[reaction].reactor();
                    let obligation = if parts.invocations.len() == 1 {
                        parts.invocations[crate::storage::BatchSlot::new(0)].obligation()
                    } else {
                        parts.reactors[reactor]
                            .invocation
                            .and_then(|slot| parts.invocations[slot].obligation())
                    };
                    if obligation == Some(reaction) && affects_reaction(reaction) {
                        self.constrain(facts.current.expect("occupied lane at current tag"));
                    }
                    if parts.reactions[reaction].ready && affects_reaction(reaction) {
                        if let Some(tag) = facts.current {
                            self.constrain(tag);
                        }
                    }
                    self.stage =
                        Stage::Reactions(reaction.as_u32().checked_add(1).map(ReactionIndex::new));
                } else {
                    self.stage = Stage::Admissions(Some(AdmissionSlot::new(0)));
                }
            }
            Stage::Admissions(index) => {
                let (exists, blocking) = gate.with(|s| {
                    let Some(slot) = index.filter(|key| s.slots.get(*key).is_some()) else {
                        return (false, None);
                    };
                    let value = match s.slots[slot].state.as_ref() {
                        Some(AcceptedState::Reserved { action, .. }) if affects_action(*action) => {
                            Some(None)
                        }
                        Some(
                            AcceptedState::Accepted { target, tag, .. }
                            | AcceptedState::Staged { target, tag }
                            | AcceptedState::Claimed { target, tag },
                        ) if affects_target(*target) => Some(Some(*tag)),
                        Some(AcceptedState::ReservedRoute { route, .. })
                            if affects_route(*route) =>
                        {
                            Some(None)
                        }
                        _ => None,
                    };
                    (true, value)
                });
                if let Some(tag) = blocking {
                    if let Some(tag) = tag {
                        self.constrain(tag);
                    } else {
                        self.candidate = None;
                        self.earliest = RouteProgress::Unknown;
                    }
                }
                self.stage = if exists {
                    Stage::Admissions(
                        index.and_then(|slot| slot.as_u32().checked_add(1).map(AdmissionSlot::new)),
                    )
                } else {
                    Stage::Future(Some(ActionIndex::new(0)))
                };
            }
            Stage::Future(index) => {
                if let Some((action, row)) =
                    index.and_then(|key| image.enclave().actions().get(key).map(|row| (key, row)))
                {
                    if affects_action(action) {
                        if let ActionTiming::Standard {
                            domain: TimingDomain::Physical,
                            min_delay_nanos,
                        } = row.timing()
                        {
                            let future = gate.with(|s| {
                                if *s.closed {
                                    return Ok(None);
                                }
                                let Some(sample) = facts.sample else {
                                    return Ok(Some(None));
                                };
                                if sample.epoch != s.epoch {
                                    return Err(ExecutionError::Timing);
                                }
                                let mut tag = Tag::new(
                                    sample
                                        .elapsed
                                        .checked_add(Duration::from_nanos(*min_delay_nanos))
                                        .ok_or(ExecutionError::Timing)?,
                                    0,
                                );
                                for previous in [*s.current, *s.last_native].into_iter().flatten() {
                                    tag = tag
                                        .checked_after(previous)
                                        .map_err(|_| ExecutionError::Timing)?;
                                }
                                tag = s
                                    .route_floor(AdmissionTarget::Action(action))
                                    .map_or(tag, |floor| tag.max(floor));
                                Ok(Some(Some(tag)))
                            })?;
                            if let Some(tag) = future {
                                if let Some(tag) = tag {
                                    self.constrain(tag);
                                } else {
                                    self.candidate = None;
                                    self.earliest = RouteProgress::Unknown;
                                }
                            }
                        }
                    }
                    self.stage =
                        Stage::Future(action.as_u32().checked_add(1).map(ActionIndex::new));
                } else {
                    self.stage = Stage::Routes(Some(RouteIndex::new(0)));
                }
            }
            Stage::Routes(index) => {
                if let Some((incoming, row)) =
                    index.and_then(|key| image.enclave().routes().get(key).map(|row| (key, row)))
                {
                    if row.direction() == RouteDirection::Inbound
                        && affects_route(incoming)
                        && (route.is_none()
                            || image.route_schedule().unwrap().routes[incoming]
                                .local_source
                                .is_none())
                    {
                        let progress = gate.with(|state| {
                            if *state.closed {
                                return Ok(RouteProgress::Sealed);
                            }
                            if row.timing_domain() == TimingDomain::Logical {
                                return Ok(state.routes[incoming].progress);
                            }
                            let Some(sample) = facts.sample else {
                                return Ok(RouteProgress::Unknown);
                            };
                            let mut tag = Tag::new(
                                sample
                                    .elapsed
                                    .checked_add(Duration::from_nanos(row.delay_nanos()))
                                    .ok_or(ExecutionError::Timing)?,
                                0,
                            );
                            for previous in
                                [*state.current, *state.last_native].into_iter().flatten()
                            {
                                tag = tag
                                    .checked_after(previous)
                                    .map_err(|_| ExecutionError::Timing)?;
                            }
                            tag = state
                                .route_floor(AdmissionTarget::Route(incoming))
                                .map_or(tag, |floor| tag.max(floor));
                            Ok::<_, ExecutionError>(RouteProgress::Earliest(tag))
                        })?;
                        match progress {
                            RouteProgress::Unknown => {
                                self.candidate = None;
                                self.earliest = RouteProgress::Unknown;
                            }
                            RouteProgress::Earliest(tag) => self.constrain(tag),
                            RouteProgress::Sealed => {}
                        }
                    }
                    self.stage =
                        Stage::Routes(incoming.as_u32().checked_add(1).map(RouteIndex::new));
                } else {
                    self.stage = Stage::Commit;
                }
            }
            Stage::Commit => {
                let committed = gate.with(|s| {
                    if *s.revision != self.revision {
                        return Ok(false);
                    }
                    if let Some(sample) = facts.sample {
                        if s.capture_floor
                            .is_none_or(|old| sample.elapsed > old.elapsed)
                        {
                            *s.capture_floor = Some(sample);
                        }
                    }
                    if let Some(reactor) = reactor {
                        if let Some(bound) = self.candidate {
                            let bound = s.publish_bound(reactor, bound);
                            parts.reactors[reactor].finality = Some(bound);
                        }
                    } else if let Some(route) = route {
                        let mut source = self.earliest;
                        if source == RouteProgress::Sealed
                            && image.route_schedule().unwrap().routes[route].shutdown
                            && !facts.shutdown_started
                        {
                            let tag = super::admission::after_bound(Tag::ZERO, facts.horizon)
                                .map_err(|_| ExecutionError::Timing)?;
                            source = RouteProgress::Earliest(
                                s.routes[route]
                                    .source_floor
                                    .map_or(tag, |floor| floor.max(tag)),
                            );
                        }
                        let progress = match source {
                            RouteProgress::Earliest(tag) => {
                                if s.routes[route].source_floor.is_some_and(|old| tag < old) {
                                    return Err(ExecutionError::Timing);
                                }
                                s.routes[route].source_floor = Some(tag);
                                self.committed_floor =
                                    Some(self.committed_floor.map_or(tag, |old| old.max(tag)));
                                RouteProgress::Earliest(logical_tag(
                                    tag,
                                    image.enclave().routes()[route].delay_nanos(),
                                )?)
                            }
                            other => other,
                        };
                        if progress != RouteProgress::Unknown {
                            if progress < s.routes[route].progress {
                                return Err(ExecutionError::Timing);
                            }
                            s.routes[route].progress = progress;
                        }
                    }
                    Ok(true)
                })?;
                if committed {
                    self.target = if let Some(reactor) = reactor {
                        ProofTarget::Reactor(reactor.as_u32().checked_add(1).map(ReactorIndex::new))
                    } else {
                        ProofTarget::Route(
                            route.unwrap().as_u32().checked_add(1).map(RouteIndex::new),
                        )
                    };
                }
                self.stage = Stage::Begin;
            }
        }
        Ok(false)
    }
}
