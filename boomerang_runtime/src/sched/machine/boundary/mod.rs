//! Admission, local work, and progress coordination for one Enclave's machine.
//!
//! [`Boundary`] retains the inspected admission revision and the next bounded protocol operation.
//! Work validates that revision before it resumes.
//! A pending work result starts a progress proof before route announcements and the final wait check.
//! Producer changes invalidate unfinished evidence and restart ingress.
//!
//! The outgoing publication ticket remains independent of this continuation.
//! Payload fan-out, progress announcements, and shutdown sealing share that single ticket slot.
//! Normal execution retains the ticket until destination acceptance.
//! Abort and failure cancel it through the machine's existing cleanup path.
//! Committed source floors survive both ticket acceptance and continuation invalidation.
//!
//! Machine helpers below mutate the existing canonical storage through the existing admission gate.
//! `Boundary` methods manage protocol state without borrowing the whole machine.
//! Admission slots and route-control rows remain in [`AdmissionState`].
//! Concrete typed payload transfer remains in [`crate::execution::ingress`].
//! Callbacks, clock reads, payload destruction, and platform waits execute outside gate operations.

use super::*;
use crate::{
    execution::setup::Pacing,
    sched::{
        admission::{AcceptedState, AdmissionState, AdmissionTarget, Reservation},
        progress::ProgressCursor,
        routes::{RoutePublication, RoutePublicationKind},
    },
    time::ExecutionEpoch,
};
use boomerang_runtime_types::image::RouteDirection;

#[cfg(test)]
mod test;

// A gated unit has no extra work quota. Defer its one observation until the gate releases.
impl<P> RetainedResults<P> for Option<Accepted> {
    const CAPTURE: bool = true;
    fn accepted<S: SchedulerStorage, E: EffectPolicy<Permits = P>>(
        &mut self,
        event: Accepted,
        _: &Machine<'_, S, E>,
    ) -> Result<(), ExecutionError> {
        *self = Some(event);
        Ok(())
    }
}

/// Relate the destination key to the producer that supplied its value.
#[cfg(feature = "diagnostics")]
fn origin(target: AdmissionTarget) -> &'static str {
    match target {
        AdmissionTarget::Action(_) => "physical",
        AdmissionTarget::Route(_) => "route",
    }
}

/// Next bounded operation between canonical work and externally admitted work.
enum Continuation {
    /// Transfer one accepted input or establish the revision for ordinary work.
    Ingress,
    /// Resume one ordinary work unit after revision validation.
    Work,
    /// Resume a scoped progress proof with the wait that triggered it.
    Proof(ProgressCursor, WaitSet),
    /// Announce changed outbound progress before validating the retained wait.
    Announce(Keys<RouteIndex>, WaitSet),
}

/// Machine-owned protocol state across bounded turns and external publication handoffs.
pub(super) struct Boundary {
    /// Next bounded operation; publication replay preserves this position.
    continuation: Continuation,
    /// Last admission revision inspected before ordinary work or a progress proof.
    revision: u64,
    /// Source obligation retained until destination acceptance or authorized cancellation.
    publication: Option<RoutePublication>,
    /// Maximum committed source floor, including evidence from proofs that later restart.
    source_floor: Option<Tag>,
}

impl Boundary {
    /// Starts ingress with no inspected producer changes or outgoing obligations.
    pub(super) fn new() -> Self {
        Self {
            continuation: Continuation::Ingress,
            revision: 0,
            publication: None,
            source_floor: None,
        }
    }

    /// Takes the next protocol operation while retaining ordinary work as its default successor.
    fn take_continuation(&mut self) -> Continuation {
        core::mem::replace(&mut self.continuation, Continuation::Work)
    }

    /// Restarts ingress without discarding a publication ticket or committed source floor.
    pub(super) fn restart_ingress(&mut self) {
        self.continuation = Continuation::Ingress;
    }

    /// Resumes ordinary work after the current ingress check.
    fn resume_work(&mut self) {
        self.continuation = Continuation::Work;
    }

    /// Invalidates unfinished proof and ingress work after an invocation report returns.
    pub(super) fn invocation_completed(&mut self) {
        if !matches!(self.continuation, Continuation::Work) {
            self.restart_ingress();
        }
    }

    /// Returns the admission revision inspected before the next work unit.
    pub(super) fn revision(&self) -> u64 {
        self.revision
    }

    /// Records the revision after an ingress inspection or a directly delivered admission.
    fn observe_revision(&mut self, revision: u64) {
        self.revision = revision;
    }

    /// Tests whether admission still has the revision inspected before ordinary work.
    pub(super) fn is_current(&self, admission: &AdmissionState<'_>) -> bool {
        *admission.revision == self.revision
    }

    /// Retains proof prerequisites or returns the next ownership handoff after one work unit.
    #[inline(always)]
    fn finish_work<P>(
        &mut self,
        result: WorkResult,
        output: &mut StepOutput<P>,
        revisit_ingress: bool,
    ) -> bool {
        if matches!(result, WorkResult::Ready) {
            if let Some(Handoff::Pending(wait)) = &output.0 {
                let wait = *wait;
                output.0 = None;
                self.resume_proof(ProgressCursor::new(self.revision), wait);
            } else {
                if matches!(output.0, Some(Handoff::Invoke { .. })) {
                    self.resume_work();
                } else {
                    self.restart_ingress();
                }
                return true;
            }
        } else if revisit_ingress {
            self.restart_ingress();
        } else {
            self.resume_work();
        }
        matches!(result, WorkResult::CleanupRelease)
    }

    /// Retains the unfinished proof and its original wait prerequisites.
    fn resume_proof(&mut self, cursor: ProgressCursor, wait: WaitSet) {
        self.continuation = Continuation::Proof(cursor, wait);
    }

    /// Retains the remaining route announcements and their original wait prerequisites.
    fn resume_announcements(&mut self, keys: Keys<RouteIndex>, wait: WaitSet) {
        self.continuation = Continuation::Announce(keys, wait);
    }

    /// Returns the outgoing obligation that blocks normal machine advancement.
    pub(super) fn publication(&self) -> Option<RoutePublication> {
        self.publication
    }

    /// Retains one publication while its source port or control row remains accountable.
    pub(super) fn retain_publication(&mut self, ticket: RoutePublication) {
        debug_assert!(self.publication.is_none());
        self.publication = Some(ticket);
    }

    /// Cancels publication after the machine establishes abort or failure cleanup.
    pub(super) fn cancel_publication(&mut self) {
        self.publication = None;
    }

    /// Retires the matching source obligation after the adapter establishes destination accounting.
    pub(super) fn accept_publication(
        &mut self,
        ticket: RoutePublication,
        epoch: ExecutionEpoch,
    ) -> Result<(), ExecutionError> {
        if self.publication != Some(ticket) || ticket.epoch != epoch {
            return Err(ExecutionError::StaleIdentity);
        }
        self.publication = None;
        Ok(())
    }

    /// Preserves committed progress that constrains later common-stop assignment.
    fn retain_source_floor(&mut self, floor: Tag) {
        self.source_floor = Some(self.source_floor.map_or(floor, |old| old.max(floor)));
    }

    /// Returns the retained source floor independently of any unfinished proof.
    pub(super) fn source_floor(&self) -> Option<Tag> {
        self.source_floor
    }
}

impl<S: SchedulerStorage, E: EffectPolicy> Machine<'_, S, E> {
    /// Retains a worker-owned payload in its occupied admission slot until bounded delivery.
    pub(crate) fn publish_ingress_payload<G: AdmissionGate>(
        &mut self,
        gate: &mut G,
        claim: Reservation,
        payload: PayloadHandle,
    ) -> Result<(), ExecutionError> {
        let mut payload = Some(payload);
        let result = gate.with(|state| {
            let (target, tag) = state.claimed(claim)?;
            if !state.matches(self.image(), self.profile().epoch)
                || payload.as_ref().unwrap().epoch() != self.profile().epoch
            {
                return Err(ExecutionError::StaleIdentity);
            }
            let revision = state
                .next_revision()
                .map_err(|_| ExecutionError::GenerationExhausted)?;
            state.replace(
                claim.id.slot,
                Some(AcceptedState::Accepted {
                    target,
                    tag,
                    payload: payload.take().unwrap(),
                }),
            );
            *state.revision = revision;
            Ok(())
        });
        if let Err(error) = result {
            self.release = payload;
            self.fail(error);
        }
        result
    }

    /// Moves a claimed payload into canonical work before retiring its obligation.
    pub(crate) fn commit_ingress<G: AdmissionGate>(
        &mut self,
        gate: &mut G,
        claim: Reservation,
        payload: PayloadHandle,
    ) -> Result<(), ExecutionError> {
        let mut payload = Some(payload);
        #[cfg(feature = "diagnostics")]
        let mut decision = None;
        let result = gate.with(|state| {
            let (target, tag) = state.claimed(claim)?;
            if !state.matches(self.image(), self.profile().epoch)
                || payload.as_ref().unwrap().epoch() != self.profile().epoch
            {
                return Err(ExecutionError::StaleIdentity);
            }
            state
                .next_revision()
                .map_err(|_| ExecutionError::GenerationExhausted)?;
            let result = match target {
                AdmissionTarget::Action(action) => self.enqueue(action, tag, payload.take()),
                AdmissionTarget::Route(route) => self.enqueue_route(route, tag, payload.take()),
            };
            #[cfg(feature = "diagnostics")]
            {
                let accepted = result.is_ok()
                    && !match target {
                        AdmissionTarget::Action(_) => self.discards_scheduled(tag),
                        AdmissionTarget::Route(_) => self.discards_ingress(tag),
                    };
                decision = Some(crate::diagnostics::Event::Admission {
                    target: target.event(),
                    tag,
                    origin: origin(target),
                    sequence: accepted.then_some(self.sequence),
                    outcome: match result {
                        Err(e) => crate::diagnostics::failure(e),
                        Ok(()) if accepted => "accepted",
                        _ => "discarded",
                    },
                });
            }
            if let Err(error) = result {
                self.fail(error);
            } else if !self.discards_ingress(tag) {
                self.lifecycle.stage = ShutdownStage::Normal;
            }
            state.retire(claim)?;
            result
        });
        #[cfg(feature = "diagnostics")]
        if let Some(event) = decision {
            self.record(event);
        }
        if payload.is_some() {
            self.release = payload;
        }
        if let Err(error) = result {
            self.fail(error);
        }
        result
    }
    /// Selects one ingress, work, or progress operation without changing the turn quota.
    pub(super) fn step_boundary<G: AdmissionGate>(
        &mut self,
        gate: &mut G,
        output: &mut StepOutput<E::Permits>,
        initial_floor: &mut bool,
        typed: &mut impl RetainedResults<E::Permits>,
    ) -> Result<bool, ExecutionError> {
        match self.boundary.continuation {
            Continuation::Work => return self.step_work_unit(gate, output, initial_floor, typed),
            Continuation::Ingress => {
                self.boundary.resume_work();
                self.step_ingress(gate, initial_floor)?;
                return Ok(false);
            }
            _ => {}
        }
        let transition = match self.boundary.take_continuation() {
            Continuation::Announce(keys, wait) => self.step_route_progress(gate, keys, wait)?,
            Continuation::Proof(cursor, wait) => self.step_progress(gate, cursor, wait)?,
            Continuation::Work | Continuation::Ingress => {
                unreachable!("ordinary continuation handled above")
            }
        };
        Ok(output.store(transition))
    }

    /// Transfers the earliest accepted handle when event capacity permits.
    ///
    /// Each transfer retains its claim until canonical enqueue completes.
    /// An empty index or full event queue resumes work without inspecting unused admission slots.
    fn step_ingress<G: AdmissionGate>(
        &mut self,
        gate: &mut G,
        initial_floor: &mut bool,
    ) -> Result<(), ExecutionError> {
        let reserved = self
            .applying_slot()
            .and_then(|slot| self.storage.invocation_values()[slot].active)
            .and_then(|active| match active.state {
                State::Accepted(ResultPlan::Journal(capacity)) => Some(capacity),
                _ => None,
            })
            .unwrap_or_default();
        let pending_reinsert = usize::from(self.modal.as_ref().is_some_and(ModalWork::holds_event));
        let record = gate.with(|state| {
            if *initial_floor {
                state.note_current(self.current);
                *initial_floor = false;
            }
            let events = self.storage.parts().events;
            let available = events.capacity() - events.len() - pending_reinsert;
            let reserves_sequence =
                reserved.sequences > 0 && self.sequence >= u64::MAX - reserved.sequences;
            let record = if available > reserved.events && !reserves_sequence {
                match state.first_accepted() {
                    Some((_, slot)) => state.take(slot)?,
                    None => None,
                }
            } else {
                None
            };
            self.boundary.observe_revision(*state.revision);
            Ok::<_, ExecutionError>(record)
        })?;
        if let Some((claim, _, _, payload)) = record {
            self.commit_ingress(gate, claim, payload)?;
            self.boundary.restart_ingress();
        } else {
            self.boundary.resume_work();
        }
        Ok(())
    }

    /// Identifies units that cannot deliver an event or select another invocation through a fused path.
    fn worker_only(&mut self) -> bool {
        if self.modal.is_some() {
            return false;
        }
        match self.phase {
            Phase::Startup(..)
            | Phase::Recur(..)
            | Phase::Prepare
            | Phase::CleanActions(..)
            | Phase::CleanPorts(..) => true,
            Phase::Propagate(_, triggers) => !triggers.is_empty(),
            Phase::Work => {
                let Some(slot) = self.applying_slot() else {
                    return false;
                };
                let active = self.storage.invocation_values()[slot].active.unwrap();
                matches!(active.state, State::Accepted(ResultPlan::Port(_)))
                    || self.effects.applying_report(slot, active.sequence)
                    || !self.storage.parts().commands.is_empty()
            }
            _ => false,
        }
    }

    /// Tests the worker's exclusive grant for the last inspected admission revision.
    pub(super) fn exclusive_work_available(&self, gate: &impl AdmissionGate) -> bool {
        S::RANKED_READY
            && self.can_retain_typed_result()
            && matches!(self.boundary.continuation, Continuation::Work)
            && gate.exclusive_empty_revision() == Some(self.boundary.revision())
    }

    /// Runs canonical work under the empty cooperative gate's exclusive borrow.
    /// The grant ends at a handoff, control request, pending release, or quota boundary.
    #[inline(never)]
    pub(super) fn run_exclusive_work<G: AdmissionGate>(
        &mut self,
        gate: &mut G,
        output: &mut StepOutput<E::Permits>,
        typed: &mut impl RetainedResults<E::Permits>,
        remaining: &mut u32,
    ) -> Result<bool, ExecutionError> {
        if !self.exclusive_work_available(gate) {
            return Ok(false);
        }
        if self.batch_waiting() {
            *remaining -= 1;
            output.emit(Handoff::Pending(WaitSet {
                active_invocation: true,
                ..WaitSet::default()
            }));
            return Ok(self.boundary.finish_work(WorkResult::Ready, output, false));
        }
        loop {
            if self.direct_port_inputs
                && self.lifecycle.authored.is_none()
                && matches!(self.phase, Phase::CleanActions(_) | Phase::CleanPorts(_))
            {
                let previous = self.current;
                let released = self.release_current_batch(typed, output, remaining);
                self.verify_completion(previous, typed)?;
                if released {
                    break Ok(true);
                }
                if *remaining == 0 || self.needs_lifecycle_work() {
                    break Ok(false);
                }
            }
            if self.check_guard(typed)? {
                break Ok(false);
            }
            let entering = self.current.is_none();
            *remaining -= 1;
            let unit = self.unit(None, output, Some(typed), remaining);
            if entering && self.current.is_some() {
                gate.with(|state| state.note_current(self.current));
            }
            let work = match unit {
                Ok(work) => work,
                Err(error) => break Err(error),
            };
            match work {
                WorkResult::CleanupRelease => break Ok(true),
                WorkResult::Ready => break Ok(self.boundary.finish_work(work, output, false)),
                WorkResult::Progress => {}
            }
            if let Some(payload) = self.release.take() {
                output.emit(Handoff::Release(payload));
                break Ok(true);
            }
            if *remaining == 0 || self.needs_lifecycle_work() {
                break Ok(false);
            }
        }
    }

    /// Drains current-tag values in ownership order. Each detached slot consumes one unit.
    fn release_current_batch(
        &mut self,
        typed: &mut impl RetainedResults<E::Permits>,
        output: &mut StepOutput<E::Permits>,
        remaining: &mut u32,
    ) -> bool {
        while *remaining != 0 && matches!(self.phase, Phase::CleanActions(_) | Phase::CleanPorts(_))
        {
            *remaining -= 1;
            if let Some(value) = self.detach_current_value() {
                match typed.release_current(value) {
                    Ok(None) => {}
                    Ok(Some(error)) => {
                        self.fail(error);
                        output.emit(Handoff::Continue);
                        return true;
                    }
                    Err(value) => {
                        output.emit(Handoff::Release(value));
                        return true;
                    }
                }
            }
        }
        if self.lifecycle.yield_after_tag && self.current.is_none() {
            output.emit(Handoff::Continue);
            return true;
        }
        false
    }

    /// Validates producer changes before releasing the gate for worker-owned bookkeeping.
    fn step_work_unit<G: AdmissionGate>(
        &mut self,
        gate: &mut G,
        output: &mut StepOutput<E::Permits>,
        initial_floor: &mut bool,
        typed: &mut impl RetainedResults<E::Permits>,
    ) -> Result<bool, ExecutionError> {
        if !self.worker_only() {
            return self.step_work_under_gate(gate, output, initial_floor, typed);
        }
        let valid = gate.with(|state| {
            if !self.boundary.is_current(state) {
                return false;
            }
            if *initial_floor {
                state.note_current(self.current);
                *initial_floor = false;
            }
            true
        });
        if !valid {
            self.boundary.restart_ingress();
            return Ok(false);
        }
        let result = self.unit(None, output, Some(typed), &mut 0)?;
        Ok(self.boundary.finish_work(result, output, false))
    }

    /// Serializes work that can deliver events, select invocations, or validate route progress.
    ///
    /// Empty report and trigger paths can reach event delivery within this unit.
    /// Worker-only phases use `step_work_unit` to release the gate before their local mutation.
    #[inline(never)]
    fn step_work_under_gate<G: AdmissionGate, R: RetainedResults<E::Permits>>(
        &mut self,
        gate: &mut G,
        output: &mut StepOutput<E::Permits>,
        initial_floor: &mut bool,
        typed: &mut R,
    ) -> Result<bool, ExecutionError> {
        let mut accepted = None;
        #[cfg(feature = "diagnostics")]
        let mut direct = None;
        #[cfg(feature = "diagnostics")]
        {
            self.diagnostic_gate = diagnostics::Reporting::Gated;
        }
        let result = gate.with(|state| {
            if !self.boundary.is_current(state) {
                self.boundary.restart_ingress();
                return Ok(false);
            }
            // Queued delivery installs a tag only into an empty current state.
            // Direct admission otherwise retains the equal current tag.
            let publish_floor = *initial_floor || self.current.is_none();
            let first = state.first_tagged();
            let events_before = self.storage.parts().events.len();
            let next = self
                .storage
                .parts()
                .events
                .peek()
                .filter(|event| event.suspended.is_none())
                .map(|event| event.tag);
            let ready_boundary = matches!(self.phase, Phase::Work)
                && self.active_invocations() == 0
                && self.modal.is_none();
            // Equal-tag queued events precede newly admitted events by publication sequence.
            let before_heap = first.filter(|(tag, _)| {
                ready_boundary
                    && self.current.is_none_or(|current| *tag == current)
                    && next.is_none_or(|next| *tag < next)
            });
            // Keep a future event queued while earlier routed input can still arrive.
            // Once we enter its tag, a retained invocation cannot yield to an earlier tag.
            let candidate = before_heap.map(|(tag, _)| tag).or(next);
            let release = candidate.filter(|tag| {
                ready_boundary
                    && self.current.is_none()
                    && self.profile().pacing == Pacing::Native
                    && (self.lifecycle.producers || !state.routes.is_empty())
                    && self
                        .sample
                        .is_some_and(|sample| sample.elapsed < tag.offset())
            });
            let ready = if let Some(tag) = release {
                WorkResult::from_ready(output.emit(Handoff::Pending(WaitSet {
                    input: true,
                    physical_release: Some(ClockSample {
                        epoch: self.profile().epoch,
                        elapsed: tag.offset(),
                    }),
                    ..WaitSet::default()
                })))
            } else if let Some((_, slot)) = before_heap.filter(|(_, slot)| {
                matches!(
                    state.slots[*slot].state,
                    Some(AcceptedState::Accepted { .. })
                )
            }) {
                let sequence = self.next_sequence()?;
                let (claim, target, tag, payload) = state.take(slot)?.unwrap();
                #[cfg(feature = "diagnostics")]
                {
                    direct = Some(crate::diagnostics::Event::Admission {
                        origin: origin(target),
                        target: target.event(),
                        tag,
                        sequence: Some(sequence),
                        outcome: "accepted",
                    });
                }
                self.enter_tag(tag);
                self.deliver_event(Event {
                    tag,
                    sequence,
                    target: target.event(),
                    modal_revision: self.modal_revision,
                    payload: Some(payload),
                    suspended: None,
                });
                state.retire(claim)?;
                self.boundary.observe_revision(*state.revision);
                WorkResult::Progress
            } else if before_heap.is_some() {
                WorkResult::from_ready(output.emit(Handoff::Pending(WaitSet {
                    capacity: true,
                    ..WaitSet::default()
                })))
            } else if self.batch_waiting() {
                WorkResult::from_ready(output.emit(Handoff::Pending(WaitSet {
                    active_invocation: true,
                    ..WaitSet::default()
                })))
            } else {
                let earliest = first.map(|(tag, _)| tag);
                let ready = if matches!(self.phase, Phase::CheckRoute { .. }) {
                    match self.step_route_check(state, earliest)? {
                        WorkStep::Selected(reaction) => {
                            self.prepare_selected(reaction, &mut 0, output)?
                        }
                        WorkStep::Progress => WorkResult::Progress,
                        WorkStep::Idle => unreachable!("route check retains its candidate"),
                    }
                } else if R::CAPTURE && self.storage.parts().commands.planned_front().is_none() {
                    // A planned result needs the actual binding outside the gate.
                    // Only a materialized command or queue delivery can use this temporary slot.
                    self.unit(earliest, output, Some(&mut accepted), &mut 0)?
                } else {
                    self.unit(earliest, output, None::<&mut ()>, &mut 0)?
                };
                if let Some(Handoff::Publish(ticket)) = &output.0 {
                    if let RoutePublicationKind::Payload { tag: Some(tag), .. } = ticket.kind() {
                        if state.routes[ticket.route()].progress.excludes(tag) {
                            return Err(ExecutionError::Timing);
                        }
                    }
                }
                ready
            };
            let revisit = self.storage.parts().events.len() < events_before
                && state.first_accepted().is_some();
            if publish_floor {
                state.note_current(self.current);
                *initial_floor = false;
            }
            // Finish the boundary here instead of transporting another optional transition tuple.
            // This changes only machine-owned continuation state under the existing gate operation.
            Ok(self.boundary.finish_work(ready, output, revisit))
        });
        #[cfg(feature = "diagnostics")]
        {
            if let Some(event) = direct {
                self.record(event);
            }
            if let diagnostics::Reporting::Pending(event) =
                core::mem::take(&mut self.diagnostic_gate)
            {
                self.record_selection(event);
            }
        }
        if let Some(event) = accepted {
            self.observe_accepted(typed, event)?;
        }
        result
    }

    /// Advances one revision-validated progress scan. Publishes available finality bounds before returning the retained wait.
    fn step_progress<G: AdmissionGate>(
        &mut self,
        gate: &mut G,
        mut cursor: ProgressCursor,
        wait: WaitSet,
    ) -> Result<Option<Handoff<E::Permits>>, ExecutionError> {
        if cursor.invalidated(gate) {
            self.boundary.restart_ingress();
            return Ok(Some(Handoff::Continue));
        }

        let facts = self.progress_facts();
        let done = cursor.step(
            self.prepared.image(),
            &mut self.storage.parts(),
            gate,
            facts,
        )?;
        if let Some(floor) = cursor.committed_source_floor() {
            self.boundary.retain_source_floor(floor);
        }
        if done {
            self.boundary
                .resume_announcements(self.image().enclave().routes().keys(), wait);
            return Ok(None);
        }
        self.boundary.resume_proof(cursor, wait);

        Ok(None)
    }

    /// Checks one outbound progress announcement or revalidates the completed scan before waiting.
    pub(super) fn step_route_progress<G: AdmissionGate>(
        &mut self,
        gate: &mut G,
        mut keys: Keys<RouteIndex>,
        wait: WaitSet,
    ) -> Result<Option<Handoff<E::Permits>>, ExecutionError> {
        let Some(route) = keys.next() else {
            self.boundary.restart_ingress();
            // Producer changes can invalidate the proof while this bounded route scan resumes.
            if gate.with(|state| !self.boundary.is_current(state)) {
                return Ok(Some(Handoff::Continue));
            }
            if self.try_idle_stop(gate)? {
                return Ok(Some(Handoff::Continue));
            }
            if self.lifecycle.state != LifecycleState::Draining {
                self.lifecycle.state = LifecycleState::Idle;
            }
            return Ok(Some(Handoff::Pending(wait)));
        };
        self.boundary.resume_announcements(keys, wait);
        let row = &self.image().enclave().routes()[route];
        if row.direction() != RouteDirection::Outbound
            || row.timing_domain() != TimingDomain::Logical
        {
            return Ok(None);
        }
        let progress = gate.with(|state| {
            let row = &mut state.routes[route];
            if row.progress == row.sent {
                None
            } else {
                row.sent = row.progress;
                Some(row.progress)
            }
        });
        let Some(progress) = progress else {
            return Ok(None);
        };
        let ticket = RoutePublication {
            epoch: self.profile().epoch,
            sequence: self.next_sequence()?,
            route,
            kind: RoutePublicationKind::Progress(progress),
        };
        self.boundary.retain_publication(ticket);
        Ok(Some(Handoff::Publish(ticket)))
    }
}
