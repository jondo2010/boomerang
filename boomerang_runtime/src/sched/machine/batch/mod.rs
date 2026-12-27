//! Reaction batches and outstanding invocation ownership within one Enclave.
//!
//! An Enclave contains reactor instances whose reactions become ready at logical tags.
//! Its [`Machine`] selects those reactions and applies the commands that their callbacks produce.
//! An invocation is one selected execution of a reaction at a particular tag.
//! A batch groups independent invocations at the same tag and compiler dependency level.
//! The configured batch width limits how many invocations remain outstanding together.
//! Width one supplies the existing sequential execution policy.
//!
//! The compiler assigns dependency levels before execution.
//! Those levels separate reactions whose state access, port access, or mode effects conflict.
//! The sibling `selection` module checks readiness, mode activity, and inbound route progress before selecting a reaction.
//! This module reserves its invocation storage and prevents another invocation from using the same reactor until retirement.
//! The machine finishes the current batch before selecting reactions at another tag or dependency level.
//!
//! For example, a Source reactor connects its output port to two independent Sink reactors in the same Enclave.
//! The Source reaction executes at an earlier dependency level.
//! Its port command makes one reaction in each Sink ready at the same tag.
//! If the compiler assigns both Sinks the same level, the machine can select them into one batch.
//! Each Enclave forms its own batches when deployment places these reactors in separate Enclaves.
//!
//! Every execution records its invocation in one scheduler-storage [`InvocationSlot`].
//! A lane is a reusable slot in this bounded table.
//!
//! 1. Reserve the slot and its reactor before permit preparation.
//! 2. Issue the callback and transfer its permits outside machine mutation.
//! 3. Record the actual outcome on callback return, deadline skip, or cancellation.
//! 4. Accept returned journals in dispatch order after every issued callback returns.
//! 5. Retire the slot after accepted commands and returned permits finish processing.
//!
//! Checked callers receive an [`Invocation`] ticket and return it through [`Machine::record_return`].
//! They use the resulting report key for [`Machine::import_report`].
//! A route-free application with `NoDeferred` can retain the issued slot inside its owner instead.
//! Its callback receives the reaction, tag, and shared machine. Both protocols complete the same row.
//!
//! Callback return alone does not free the lane.
//! The binding retains its command journal until the machine accepts it.
//! The machine validates the complete journal before taking any command or payload handle.
//! Only one journal occupies the existing machine command queue at a time.
//! Deferred device operations can remain unresolved after lane retirement; the effect policy continues to account for those operations.
//!
//! Actual callback outcomes and logical command import have separate entrypoints.
//! `record_return` immediately retains known device commitments and failure evidence, even when an earlier callback has not returned.
//! `import_report` orders logical effects, such as port publication and action scheduling, by dispatch sequence.
//! If a later Sink returns first, its device outcome is recorded immediately, but its commands wait for the earlier Sink.
//! Failure cannot erase a peer's known device commitment.
//!
//! An issued row remains occupied through physical-release waits.
//! Stop and failure let the driver cancel unstarted tickets through [`Machine::cancel_invocation`].
//! A callback that already started still owes its actual outcome.
//! Progress proofs retain each outstanding invocation as work for its affected reactors.
//! Successful shutdown waits for all slots to retire.
//!
//! [`Batch`] holds counts and typed cursors; scheduler storage holds the invocation rows.
//! Dispatch and return use direct slot lookup and the owning reactor's reservation mark.
//! They neither rebuild the compiler's dependency graph nor scan all active invocations.
//! Checked slot generations reject returns from earlier uses of the same storage.
//!
//! The machine reuses the slot domain only after the whole batch retires.
//! Drivers own callback execution, callback state borrows, and unimported journals.
//! [`crate::execution::driver::BatchDriver`] supports sequential and platform-selected parallel dispatch.

use super::*;
use crate::{execution::invocation::InvocationOrigin, storage::BatchSlot};

#[cfg(test)]
mod test;

/// Scheduler storage for one outstanding reaction invocation in an Enclave.
///
/// Generated or caller-owned scheduler storage supplies a fixed table of these rows before machine construction.
/// Each occupied row reserves its reactor through callback execution, command application, and returned-permit processing.
/// The row stores identity and lifecycle state. The binding retains unimported commands.
/// The machine alone changes the row. An empty row retains its generation to reject an earlier occupant's return.
#[derive(Clone, Copy, Default)]
pub struct InvocationSlot {
    /// Checked reuse counter that distinguishes successive invocations in this slot.
    generation: u64,
    /// Invocation that still owns this slot, including returned callbacks with unfinished command or permit work.
    pub(super) active: Option<Active>,
}

impl InvocationSlot {
    /// Reads an occupied row during the existing bounded progress scan.
    pub(crate) fn obligation(&self) -> Option<ReactionIndex> {
        self.active.map(|active| active.reaction)
    }
    /// Checks setup backing without exposing mutable lifecycle fields.
    pub(crate) fn is_empty(&self) -> bool {
        self.active.is_none()
    }
}

/// Processing stage of one reaction invocation in its reserved scheduler slot.
#[derive(Clone, Copy)]
pub(super) enum State {
    /// The machine prepares deferred-operation permits before it issues the callback ticket.
    Preparing,
    /// The driver waits for physical release or executes the callback. It still owes the actual outcome.
    Issued,
    /// The machine retains the actual outcome; the binding still owns the command journal.
    Returned(ActualInvocation),
    /// The machine owns the accepted result and owes its publication before retirement.
    Accepted(ResultPlan),
    /// The machine retains returned permit work without a logical result.
    Canceled,
}

/// Publication work retained by a preflight receipt and its accepted invocation row.
#[derive(Clone, Copy)]
pub(crate) enum ResultPlan {
    /// Use the command journal and retain these admission reservations.
    Journal(ResultCapacity),
    /// Publish the binding's sole local port value.
    Port(PortIndex),
    /// The row owes retirement after all values have transferred.
    Empty,
}

/// Queue and sequence capacity set aside for the validated portion of a result.
#[derive(Clone, Copy, Default)]
pub(crate) struct ResultCapacity {
    /// Additional queue slots reserved at the current publication position.
    pub(super) events: usize,
    /// Future insertions that reuse slots released by preceding resets.
    pub(super) recycled: u64,
    /// Event and outbound route publication sequences.
    pub(super) sequences: u64,
}

/// Identity and processing stage of the reaction invocation that currently occupies a scheduler slot.
#[derive(Clone, Copy)]
pub(super) struct Active {
    /// Checked dispatch sequence that fixes logical command order independently of callback return order.
    pub(super) sequence: u64,
    /// Selected model reaction; a deadline handler replaces its callback without changing this identity.
    pub(super) reaction: ReactionIndex,
    /// Current permit-preparation, callback, or command-processing stage.
    pub(super) state: State,
}

impl Active {
    /// Checks whether the binding still owes its actual callback return.
    pub(super) fn issued(self) -> bool {
        matches!(self.state, State::Issued)
    }
}

/// Machine-owned selection and command-import position for one Enclave's current reaction batch.
///
/// Scheduler storage holds the individual invocation rows.
/// These cursors allocate slots in dispatch order and retain the next journal's import position.
/// The first selected invocation fixes the tag and compiler dependency level for the batch.
/// New selection starts after every occupied slot retires.
pub(super) struct Batch {
    /// Maximum outstanding invocations selected by execution policy, within the compiled storage bound.
    pub(super) width: usize,
    /// Remaining unused slots in dispatch order; retired slots become available after the whole batch finishes.
    pub(super) available: Keys<BatchSlot>,
    /// Next slot in dispatch order whose journal can enter the machine command queue after earlier work retires.
    pub(super) imports: Keys<BatchSlot>,
    /// Slot whose deferred-operation permits the machine currently prepares; preparation proceeds one invocation at a time.
    pub(super) preparing: Option<BatchSlot>,
    /// Slot whose accepted commands or cancellation the machine currently processes before retirement.
    pub(super) applying: Option<BatchSlot>,
    /// A driver holds a read-only preview of the next journal's canonical queue.
    pub(super) previewing: bool,
    /// Occupied slots, including callbacks that returned but retain unfinished commands or permit processing.
    pub(super) active: usize,
    /// Issued callbacks that still owe an outcome, including callbacks that wait for physical release.
    pub(super) issued: usize,
    /// Logical tag and compiler dependency level established by the batch's first selected reaction.
    pub(super) frontier: Option<(Tag, u32)>,
    /// The machine still accepts independent ready reactions into this batch, within its remaining width and storage.
    pub(super) filling: bool,
}

impl Batch {
    /// Starts an empty batch over prevalidated typed backing.
    pub(super) fn new(keys: Keys<BatchSlot>) -> Self {
        Self {
            width: 1,
            available: keys,
            imports: keys,
            preparing: None,
            applying: None,
            previewing: false,
            active: 0,
            issued: 0,
            frontier: None,
            filling: true,
        }
    }
    /// Checks policy width and remaining lanes without scanning active rows.
    pub(super) fn can_fill(&self) -> bool {
        self.filling && self.active < self.width && self.available.peek().is_some()
    }
}

impl<S: SchedulerStorage> Machine<'_, S, crate::sched::effects::NoDeferred> {
    /// Pairs an application-owned binding with the storage used for retained results.
    pub(crate) fn configure_binding_storage(&mut self, direct_ports_match: Option<bool>) {
        let image = self.prepared.image();
        self.retained_result_supported = direct_ports_match != Some(false)
            && !image.has_delays()
            && image.enclave().routes().is_empty()
            && image.enclave().modes().is_empty()
            && image.local().capacities.active_invocations == 1
            && !image
                .enclave()
                .reactions()
                .values()
                .any(|row| row.external_effect())
            && !self.profile().physical_mapping
            && image.local().capacities.deferred_operations == 0
            && !image.enclave().actions().values().any(|action| {
                matches!(
                    action.timing(),
                    ActionTiming::Standard {
                        domain: TimingDomain::Physical,
                        ..
                    }
                )
            });
        self.direct_port_inputs =
            self.retained_result_supported && direct_ports_match == Some(true);
    }
}

impl<S: SchedulerStorage, E: EffectPolicy> Machine<'_, S, E> {
    /// Reads the invocation in the fixed slot for single-lane storage.
    #[inline]
    pub(super) fn first_lane(&self) -> Option<Active> {
        self.storage.invocation_values()[BatchSlot::new(0)].active
    }

    /// Identifies the lane whose accepted result or cancellation still needs work.
    #[inline]
    pub(super) fn applying_slot(&self) -> Option<BatchSlot> {
        if S::SINGLE_LANE {
            self.first_lane()
                .filter(|row| matches!(row.state, State::Accepted(_) | State::Canceled))
                .map(|_| BatchSlot::new(0))
        } else {
            self.batch.applying
        }
    }

    /// Identifies the lane that still needs permits before dispatch.
    #[inline]
    pub(super) fn preparing_slot(&self) -> Option<BatchSlot> {
        if S::SINGLE_LANE {
            self.first_lane()
                .filter(|row| matches!(row.state, State::Preparing))
                .map(|_| BatchSlot::new(0))
        } else {
            self.batch.preparing
        }
    }

    /// Counts issued tickets whose callbacks still owe an outcome.
    #[inline]
    pub(super) fn issued_count(&self) -> usize {
        if S::SINGLE_LANE {
            usize::from(self.first_lane().is_some_and(Active::issued))
        } else {
            self.batch.issued
        }
    }

    /// Checks whether the machine can reserve another lane in this batch.
    #[inline]
    pub(super) fn can_fill_batch(&self) -> bool {
        if S::SINGLE_LANE {
            self.first_lane().is_none()
        } else {
            self.batch.can_fill()
        }
    }

    /// Ends filling while retaining every candidate from an interrupted bounded scan.
    pub(super) fn finish_filling(&mut self) {
        if !S::SINGLE_LANE {
            self.batch.filling = false;
        }
        let (keys, best) = match self.phase {
            Phase::Select(keys, _, best) => (keys, best),
            Phase::CheckRoute {
                reaction,
                keys,
                best,
                ..
            } => {
                self.selection.insert(reaction, self.prepared.image());
                (keys, best)
            }
            _ => return,
        };
        if let Some(best) = best {
            self.selection.insert(best, self.prepared.image());
        }
        if let Some(rows) = keys.remaining() {
            self.selection.include(rows, None);
        }
        self.phase = Phase::Work;
    }

    /// Reports whether only external returns or journal import can advance this batch.
    pub(super) fn batch_waiting(&self) -> bool {
        if S::SINGLE_LANE {
            return self
                .first_lane()
                .is_some_and(|row| matches!(row.state, State::Issued | State::Returned(_)));
        }
        self.active_invocations() > 0
            && !self.can_fill_batch()
            && self.preparing_slot().is_none()
            && self.applying_slot().is_none()
    }

    /// Reserves a scheduler slot and its reactor before deferred-operation preparation.
    ///
    /// `reaction` identifies the selected ready reaction. `sequence` fixes its command-import order.
    /// `tag` identifies its logical execution time and must match the current batch's tag.
    /// The reaction's compiler level must also match the batch.
    #[inline(always)]
    pub(super) fn reserve_invocation(
        &mut self,
        reaction: ReactionIndex,
        sequence: u64,
        tag: Tag,
        state: State,
    ) -> Result<BatchSlot, ExecutionError> {
        let level = self.image().enclave().reactions()[reaction].dependency_level();
        let reactor = self.image().enclave().reactions()[reaction].reactor();
        if !self.can_fill_batch()
            || (!S::RANKED_READY
                && self
                    .batch
                    .frontier
                    .is_some_and(|frontier| frontier != (tag, level)))
        {
            return Err(ExecutionError::Invocation);
        }
        let mut parts = self.storage.parts();
        if !S::SINGLE_LANE && parts.reactors[reactor].invocation.is_some() {
            return Err(ExecutionError::Invocation);
        }
        let active = Active {
            sequence,
            reaction,
            state,
        };
        let batch = &mut self.batch;
        // A single lane owns the first slot for every dispatch. Its cursors stay in place.
        let slot = if S::SINGLE_LANE {
            Some(BatchSlot::new(0))
        } else if batch.width == 1 {
            batch.available.peek()
        } else {
            batch.available.next()
        }
        .ok_or(ExecutionError::Invocation)?;
        let row = &mut parts.invocations[slot];
        row.generation = row
            .generation
            .checked_add(1)
            .ok_or(ExecutionError::GenerationExhausted)?;
        row.active = Some(active);
        if !S::SINGLE_LANE {
            parts.reactors[reactor].invocation = Some(slot);
            batch.active += 1;
            if matches!(state, State::Issued) {
                batch.issued += 1;
            } else {
                batch.preparing = Some(slot);
            }
        }
        if !S::RANKED_READY && batch.width > 1 {
            batch.frontier.get_or_insert((tag, level));
        }
        #[cfg(feature = "diagnostics")]
        self.record_selection(crate::diagnostics::Event::Invocation {
            sequence,
            reaction,
            tag,
            phase: "dispatch",
        });
        Ok(slot)
    }

    /// Marks the prepared row issued before its permits leave the machine.
    #[inline(always)]
    pub(super) fn issue_invocation(&mut self) -> BatchSlot {
        let slot = if S::SINGLE_LANE {
            BatchSlot::new(0)
        } else {
            self.batch.preparing.take().expect("prepared lane")
        };
        let mut parts = self.storage.parts();
        let active = parts.invocations[slot]
            .active
            .as_mut()
            .expect("prepared invocation");
        active.state = State::Issued;
        if !S::SINGLE_LANE {
            self.batch.issued += 1;
        }
        slot
    }

    /// Exports an issued row to a checked caller.
    pub(crate) fn export_ticket(
        &self,
        slot: BatchSlot,
        permits: E::Permits,
    ) -> Invocation<E::Permits> {
        let rows = self.storage.invocation_values();
        let row = &rows[slot];
        let active = row.active.expect("issued invocation");
        Invocation {
            origin: InvocationOrigin::new(self.prepared.image().enclave().enclave_id().as_str()),
            epoch: self.prepared.profile().epoch,
            slot,
            generation: row.generation,
            sequence: active.sequence,
            reaction: active.reaction,
            tag: self.invocation_tag(),
            permits,
        }
    }

    /// Retires one lane after commands and returned permits no longer own machine work.
    #[inline(always)]
    pub(super) fn retire_invocation(&mut self, slot: BatchSlot) {
        let batch = &mut self.batch;
        let mut parts = self.storage.parts();
        let active = parts.invocations[slot]
            .active
            .take()
            .expect("occupied invocation lane");
        if S::SINGLE_LANE {
            return;
        }
        let reactor = self.prepared.image().enclave().reactions()[active.reaction].reactor();
        parts.reactors[reactor].invocation = None;
        batch.active -= 1;
        if S::RANKED_READY || batch.width == 1 {
            debug_assert_eq!(batch.issued, 0);
            batch.preparing = None;
            batch.applying = None;
            batch.filling = true;
            return;
        }
        if batch.imports.peek() == Some(slot) {
            batch.imports.next();
        }
        if batch.applying == Some(slot) {
            batch.applying = None;
        }
        if batch.preparing == Some(slot) {
            batch.preparing = None;
        }
        if batch.active > 0 && batch.applying.is_none() {
            if let Some(next) = batch.imports.peek() {
                if parts.invocations[next]
                    .active
                    .is_some_and(|active| matches!(active.state, State::Canceled))
                {
                    batch.applying = Some(next);
                }
            }
        }
        if batch.active == 0 {
            let width = batch.width;
            *batch = Batch::new(parts.invocations.keys());
            batch.width = width;
        }
    }

    /// Checks a suspended driver's identity before it consumes a wake or resumes a callback.
    pub(crate) fn check_pending_invocation(
        &self,
        invocation: &Invocation<E::Permits>,
    ) -> Result<(), ExecutionError> {
        self.validate_ticket(invocation).map(|_| ())
    }

    /// Validates a ticket without releasing its lane, reactor mark, or permit ownership.
    pub(super) fn validate_ticket(
        &self,
        invocation: &Invocation<E::Permits>,
    ) -> Result<Active, ExecutionError> {
        let row = self.storage.invocation_values();
        let row = row
            .get(invocation.slot)
            .ok_or(ExecutionError::StaleIdentity)?;
        let active = row.active.ok_or(ExecutionError::StaleIdentity)?;
        if invocation.origin != InvocationOrigin::new(self.image().enclave().enclave_id().as_str())
            || !active.issued()
            || invocation.epoch != self.prepared.profile().epoch
            || row.generation != invocation.generation
            || invocation.sequence != active.sequence
            || invocation.reaction != active.reaction
            || Some(invocation.tag) != self.current
        {
            return Err(ExecutionError::StaleIdentity);
        }
        Ok(active)
    }

    /// A width-one return must accept its journal in this call.
    pub(super) fn finish_sequential_import(
        &mut self,
        status: ImportStatus,
    ) -> Result<(), ExecutionError> {
        match status {
            ImportStatus::Accepted => Ok(()),
            ImportStatus::Waiting => {
                self.failure.get_or_insert(ExecutionError::Invocation);
                Err(ExecutionError::Invocation)
            }
        }
    }

    /// Retains the canceled row until earlier journals and returned permit work finish.
    pub(super) fn apply_cancellation(&mut self, slot: BatchSlot) {
        self.storage.parts().invocations[slot]
            .active
            .as_mut()
            .unwrap()
            .state = State::Canceled;
        if !S::SINGLE_LANE
            && self.batch.imports.peek() == Some(slot)
            && self.applying_slot().is_none()
        {
            self.batch.applying = Some(slot);
        }
        self.boundary.restart_ingress();
    }

    /// Records the return and its actual effects before logical journal validation.
    pub(super) fn record_outcome(
        &mut self,
        slot: BatchSlot,
        active: Active,
        actual: ActualInvocation,
        effect: OutputOutcome,
        error: Option<ExecutionError>,
        permits: E::Permits,
    ) {
        self.storage.parts().invocations[slot]
            .active
            .as_mut()
            .unwrap()
            .state = State::Returned(actual);
        if !S::SINGLE_LANE {
            self.batch.issued -= 1;
        }
        self.finish_filling();
        self.boundary.invocation_completed();
        let selected = self.reported_reaction(active.reaction, actual);
        let owner = selected.as_ref().copied().unwrap_or(active.reaction);
        let direct = self.record_direct_outcome(owner, effect, actual == ActualInvocation::Skipped);
        let submitted = self.effects.submitted(&permits);
        let permit_result = self.effects.report(slot, active.sequence, owner, permits);
        let permitted = if actual == ActualInvocation::Skipped {
            0
        } else {
            self.image().local().reactions[owner].deferred_operations
        };
        let error = error
            .or_else(|| (effect.is_pending() && submitted == 0).then_some(ExecutionError::Effect));
        let failure = error
            .or_else(|| selected.err())
            .or(match direct {
                Ok(true) => Some(ExecutionError::Effect),
                Err(error) => Some(error),
                _ => None,
            })
            .or_else(|| permit_result.err())
            .or_else(|| (submitted > permitted).then_some(ExecutionError::Invocation))
            .or_else(|| {
                matches!(
                    actual,
                    ActualInvocation::Failed | ActualInvocation::HandlerFailed(_)
                )
                .then_some(ExecutionError::Invocation)
            });
        if let Some(error) = failure {
            self.failure.get_or_insert(error);
        }
        if actual != ActualInvocation::Skipped {
            self.record_execution();
        }
    }

    /// Counts one attempted callback, including a callback that failed.
    fn record_execution(&mut self) {
        if let Some(count) = self.executed.checked_add(1) {
            self.executed = count;
        } else {
            self.failure.get_or_insert(ExecutionError::Invocation);
        }
        if !self.executed_current {
            self.last_executed = self.current;
            self.executed_current = true;
        }
    }

    /// Accepts a validated logical body result on the exclusive owner's issued row.
    ///
    /// The current machine tag remains active until every invocation at that tag retires.
    /// Publication and retirement still consume the machine's normal work budget.
    #[inline(always)]
    pub(crate) fn accept_owned_body(
        &mut self,
        slot: BatchSlot,
        plan: ResultPlan,
        failure: impl FnOnce() -> Option<ExecutionError>,
    ) -> Result<(), ExecutionError> {
        debug_assert!(self.can_retain_typed_result());
        debug_assert_eq!(self.issued_count(), 1);
        debug_assert!(matches!(self.phase, Phase::Work));
        self.record_execution();
        if !S::SINGLE_LANE {
            self.batch.issued = 0;
            self.batch.filling = false;
        }
        self.boundary.invocation_completed();
        let mut parts = self.storage.parts();
        let row = parts.invocations[slot]
            .active
            .as_mut()
            .expect("issued logical invocation");
        debug_assert!(row.issued());
        // The final failure read orders acceptance against other producers.
        if let Some(error) = self.failure.or_else(failure) {
            row.state = State::Returned(ActualInvocation::Body);
            self.fail(error);
            return Err(error);
        }
        row.state = State::Accepted(plan);
        if !S::SINGLE_LANE {
            self.batch.applying = Some(slot);
        }
        Ok(())
    }

    /// Reads the row held by the application owner through callback execution or physical release.
    #[inline]
    fn issued_row(&self, slot: BatchSlot) -> Result<&Active, ExecutionError> {
        self.storage
            .invocation_values()
            .get(slot)
            .and_then(|row| row.active.as_ref())
            .filter(|active| active.issued())
            .ok_or(ExecutionError::Invocation)
    }

    /// Borrows owned callback coordinates without exporting a return identity.
    #[inline]
    pub(crate) fn owned_callback(
        &self,
        slot: BatchSlot,
    ) -> Result<(ReactionIndex, Tag), ExecutionError> {
        let active = self.issued_row(slot)?;
        Ok((active.reaction, self.invocation_tag()))
    }

    /// Records an application-owned callback return on its issued row.
    pub(crate) fn complete_owned(
        &mut self,
        slot: BatchSlot,
        permits: E::Permits,
        actual: ActualInvocation,
        effect: OutputOutcome,
        commands: ResultCommands<'_>,
        failure: impl FnOnce() -> Option<ExecutionError>,
    ) -> Result<(), ExecutionError> {
        let active = *self.issued_row(slot)?;
        self.record_outcome(slot, active, actual, effect, None, permits);
        let status = self.import_journal(slot, active, actual, commands, None, failure)?;
        self.finish_sequential_import(status)
    }

    /// Cancels an unstarted application-owned callback on its issued row.
    pub(crate) fn cancel_owned(
        &mut self,
        slot: BatchSlot,
        permits: E::Permits,
    ) -> Result<(), ExecutionError> {
        let active = *self.issued_row(slot)?;
        self.record_outcome(
            slot,
            active,
            ActualInvocation::Skipped,
            OutputOutcome::NotReported,
            None,
            permits,
        );
        self.apply_cancellation(slot);
        Ok(())
    }

    /// Checks the report key and reads the matching callback outcome.
    fn returned_row(&self, key: &ReportKey) -> Result<(Active, ActualInvocation), ExecutionError> {
        let rows = self.storage.invocation_values();
        let row = rows.get(key.slot).ok_or(ExecutionError::StaleIdentity)?;
        let active = row.active.ok_or(ExecutionError::StaleIdentity)?;
        let State::Returned(actual) = active.state else {
            return Err(ExecutionError::StaleIdentity);
        };
        if key.origin != InvocationOrigin::new(self.image().enclave().enclave_id().as_str())
            || key.epoch != self.profile().epoch
            || key.generation != row.generation
            || key.sequence != active.sequence
        {
            return Err(ExecutionError::StaleIdentity);
        }
        Ok((active, actual))
    }

    /// Validates a suspended report before the driver resumes its preview.
    pub(crate) fn check_returned_report(&self, key: &ReportKey) -> Result<(), ExecutionError> {
        self.returned_row(key).map(|_| ())
    }

    /// Checks whether the actual callback declares a mode transition.
    pub(crate) fn has_modal_result(
        &self,
        selected: ReactionIndex,
        actual: ActualInvocation,
    ) -> bool {
        actual != ActualInvocation::Skipped
            && self
                .reported_reaction(selected, actual)
                .is_ok_and(|reaction| {
                    self.image().enclave().reactions()[reaction]
                        .mode_effect()
                        .is_some()
                })
    }

    /// Starts a preview only at the head of the ordered import stream.
    pub(crate) fn begin_modal_check(
        &mut self,
        key: &ReportKey,
    ) -> Result<Option<crate::sched::modes::TransitionCheck>, ExecutionError> {
        let (active, actual) = self.returned_row(key)?;
        if self.failure.is_some()
            || !self.import_ready(key.slot)
            || actual == ActualInvocation::Skipped
        {
            return Ok(None);
        }
        let reaction = self.reported_reaction(active.reaction, actual)?;
        let Some(effect) = self.image().enclave().reactions()[reaction].mode_effect() else {
            return Ok(None);
        };
        if self.batch.previewing {
            return Err(ExecutionError::Invocation);
        }
        self.batch.previewing = true;
        Ok(Some(crate::sched::modes::TransitionCheck::new(
            effect,
            active.reaction,
            self.invocation_tag(),
            self.modal_revision,
        )))
    }

    /// Releases the preview's exclusive access to the canonical work state.
    pub(crate) fn cancel_modal_check(&mut self) {
        self.batch.previewing = false;
    }

    /// Spends one driver's work grant on the read-only transition check.
    pub(crate) fn advance_modal_check(&mut self, check: &mut crate::sched::modes::TransitionCheck) {
        let view = self.prepared.image();
        let parts = self.storage.parts();
        for _ in 0..view.local().capacities.work_per_turn {
            if check.step(view, &parts) {
                break;
            }
        }
    }

    /// Imports the returned journal with its completed preview when one exists.
    pub(crate) fn import_result(
        &mut self,
        key: &ReportKey,
        commands: ResultCommands<'_>,
        checked: Option<&crate::sched::modes::TransitionCheck>,
        failure: impl FnOnce() -> Option<ExecutionError>,
    ) -> Result<ImportStatus, ExecutionError> {
        let (active, actual) = self.returned_row(key)?;
        if self.batch.previewing {
            let Some(check) = checked else {
                return Ok(ImportStatus::Waiting);
            };
            debug_assert!(check.is_done());
            self.batch.previewing = false;
        }
        self.import_journal(key.slot, active, actual, commands, checked, failure)
    }

    /// Checks whether the lane is next in dispatch order and can own the command queue.
    fn import_ready(&self, slot: BatchSlot) -> bool {
        self.issued_count() == 0
            && self.preparing_slot().is_none()
            && self.batch.imports.peek() == Some(slot)
            && self.applying_slot().is_none()
    }

    /// Imports a returned journal after all callbacks return and earlier lanes retire.
    fn import_journal(
        &mut self,
        slot: BatchSlot,
        active: Active,
        actual: ActualInvocation,
        commands: ResultCommands<'_>,
        checked: Option<&crate::sched::modes::TransitionCheck>,
        failure: impl FnOnce() -> Option<ExecutionError>,
    ) -> Result<ImportStatus, ExecutionError> {
        if !self.import_ready(slot) {
            return Ok(ImportStatus::Waiting);
        }
        let plan = self.accept_journal(active, actual, commands, checked, failure)?;
        self.storage.parts().invocations[slot]
            .active
            .as_mut()
            .unwrap()
            .state = State::Accepted(plan);
        if !S::SINGLE_LANE {
            self.batch.applying = Some(slot);
        }
        self.boundary.invocation_completed();
        Ok(ImportStatus::Accepted)
    }
    /// Validates every command before moving any journal ownership into scheduler storage.
    fn accept_journal(
        &mut self,
        active: Active,
        actual: ActualInvocation,
        commands: ResultCommands<'_>,
        checked: Option<&crate::sched::modes::TransitionCheck>,
        failure: impl FnOnce() -> Option<ExecutionError>,
    ) -> Result<ResultPlan, ExecutionError> {
        if let Some(error) = self.failure {
            return Err(error);
        }
        let plan = match &commands {
            ResultCommands::Borrowed(commands) => {
                self.check_journal_capacity(commands.len())?;
                let selected = self.reported_reaction(active.reaction, actual)?;
                let capacity = self
                    .validate_journal(
                        active.reaction,
                        selected,
                        self.invocation_tag(),
                        actual == ActualInvocation::Skipped,
                        commands,
                        checked,
                    )
                    .inspect_err(|error| {
                        self.failure.get_or_insert(*error);
                    })?;
                ResultPlan::Journal(capacity)
            }
            ResultCommands::Provisional(plan) => plan.ok_or(ExecutionError::Invocation)?,
        };
        // An empty read orders acceptance before any later peer failure.
        if let Some(error) = failure() {
            self.fail(error);
            return Err(error);
        }
        let ResultCommands::Borrowed(commands) = commands else {
            return Ok(plan);
        };
        let journal = self.storage.parts().commands;
        for entry in commands {
            if let Some(command) = entry.take() {
                if let Err(command) = journal.push(command) {
                    *entry = Some(command);
                    self.failure.get_or_insert(ExecutionError::Capacity {
                        resource: "invocation journal",
                    });

                    return Err(ExecutionError::Capacity {
                        resource: "invocation journal",
                    });
                }
            }
        }
        Ok(plan)
    }
}
