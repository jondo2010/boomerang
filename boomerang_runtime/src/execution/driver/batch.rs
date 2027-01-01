//! Sequential execution of bounded machine batches.
//!
//! `BatchDriver` fills a compiler-level batch before callback entry. It invokes callbacks in
//! dispatch order and retains each generic journal in a typed lane. Actual return headers reach
//! the machine immediately. Logical commands enter the machine only after all callbacks return.
//! The ordinary `Bindings` interface remains sufficient because each callback's commands move
//! into its lane before the next callback starts. This adapter requires no allocator or `Send` state.
//!
//! Physical waits retain tickets and advance the existing proof and route-publication protocol.
//! Stop or failure cancels unstarted tickets. Rejected journals release their payloads through
//! bindings during error cleanup. The machine retains accepted commands and effect evidence.

use super::*;
use crate::{
    execution::invocation::InvocationBuffer,
    storage::{inline_table, BatchSlot, InlineTable, TableStorage},
};
use tinymap::Keys;

/// Caller-owned callback state for one reserved invocation lane.
pub struct BatchLane<P, J> {
    /// Unstarted ticket, including its pre-reserved permits.
    ticket: Option<Invocation<P>>,
    /// Accepted actual-return identity awaiting canonical command import.
    report: Option<ReportKey>,
    /// Generic commands retained until canonical import or error cleanup.
    commands: J,
    /// Coordinates needed to adapt a completed frame after every outcome is recorded.
    parallel: Option<((ReactionIndex, Tag), ActualInvocation)>,
}

impl<P, J> BatchLane<P, J> {
    /// Construct an unoccupied lane with a private journal.
    pub fn empty(commands: J) -> Self {
        Self {
            ticket: None,
            report: None,
            commands,
            parallel: None,
        }
    }
}

/// Staging storage between callback return and ordered machine import.
pub trait LaneJournal {
    /// Check the compiled reservation before dispatch.
    fn supports(bound: usize) -> bool;
    /// Reserve the full report before taking ownership of any command.
    fn stage(
        &mut self,
        commands: &mut [Option<Command>],
        bound: usize,
    ) -> Result<(), ExecutionError>;
    /// Borrow only the initialized report domain.
    fn report(&mut self) -> &mut [Option<Command>];
}
impl<const N: usize> LaneJournal for InvocationBuffer<N> {
    fn supports(bound: usize) -> bool {
        bound <= N
    }
    fn stage(
        &mut self,
        commands: &mut [Option<Command>],
        bound: usize,
    ) -> Result<(), ExecutionError> {
        if commands.len() > N || commands.len() > bound {
            return Err(ExecutionError::Capacity {
                resource: "invocation journal",
            });
        }
        for command in commands.iter_mut().filter_map(Option::take) {
            self.push(command).expect("validated journal capacity");
        }
        Ok(())
    }
    fn report(&mut self) -> &mut [Option<Command>] {
        self.commands()
    }
}

/// Inline backing for generated batches.
pub type BatchDriver<C, P, const B: usize, const J: usize> = BatchEngine<
    C,
    P,
    InvocationBuffer<J>,
    InlineTable<BatchSlot, BatchLane<P, InvocationBuffer<J>>, B>,
>;

/// Proof state needed before the platform waits on an unstarted callback.
#[derive(Clone, Copy, PartialEq, Eq)]
enum BoundaryState {
    /// The preceding machine wait settled proof and route announcements.
    Settled,
    /// No settled machine wait precedes this callback attempt.
    Unsettled,
    /// Physical release or control requires bounded machine turns before retry.
    Waiting,
}

/// The next bounded driver operation over its typed lane backing.
enum Stage {
    /// Ask the machine for another eligible ticket or a settled wait.
    Fill,
    /// Invoke or cancel one retained ticket.
    Execute(Keys<BatchSlot>, BoundaryState),
    /// Record the actual return of one platform-dispatched callback.
    Report(Keys<BatchSlot>),
    /// Adapt one typed journal after all platform callbacks return.
    Collect(Keys<BatchSlot>),
    /// Try one report in dispatch order while the machine applies earlier commands.
    Import(Keys<BatchSlot>),
    /// Every journal transferred; wait for machine-side retirement.
    Drain,
}

/// An allocator-free owner for portable batch accounting.
///
/// `B` bounds retained tickets and return headers. `J` bounds each lane's generic command journal.
/// The selected width must fit both `B` and the compiled active-invocation capacity.
/// Existing generated applications continue to use width-one [`Driver`] by default.
/// The binding can select parallel dispatch. The default accepts application state without `Send`.
pub struct BatchEngine<C, P, J, T> {
    /// Existing clock and timing validation shared with the ordinary driver.
    driver: Driver<C, P>,
    /// Bounded ticket and journal ownership indexed by machine lane.
    lanes: T,
    /// Journal type stored in each lane.
    journal: core::marker::PhantomData<J>,
    /// Selected execution width, validated against the machine before the first turn.
    width: u32,
    /// Machine policy has passed capacity validation.
    configured: bool,
    /// Next batch-fill, callback, or import operation.
    stage: Stage,
    /// Preview for the lane at the head of the import stream.
    modal: Option<TransitionCheck>,
}

impl<C, P, const B: usize, const J: usize> BatchDriver<C, P, B, J> {
    /// Reserves fixed backing before any application callback.
    ///
    /// `clock` supplies platform time. `width` selects simultaneous outstanding tickets.
    /// Construction rejects zero width or insufficient ticket backing.
    pub fn new(clock: C, width: u32) -> Result<Self, ExecutionError> {
        if width == 0 || width as usize > B {
            return Err(ExecutionError::Capacity {
                resource: "batch driver lanes",
            });
        }
        Self::with_lanes(
            clock,
            inline_table(width as usize, |_| {
                BatchLane::empty(InvocationBuffer::default())
            })?,
        )
    }
}

impl<C, P, J: LaneJournal, T: TableStorage<BatchSlot, BatchLane<P, J>>> BatchEngine<C, P, J, T> {
    /// Bind the machine to caller-reserved lanes.
    pub fn with_lanes(clock: C, lanes: T) -> Result<Self, ExecutionError> {
        let width = u32::try_from(lanes.view().len())
            .ok()
            .filter(|n| *n > 0)
            .ok_or(ExecutionError::Capacity {
                resource: "batch driver lanes",
            })?;
        Ok(Self {
            driver: Driver::new(clock),
            lanes,
            journal: core::marker::PhantomData,
            width,
            configured: false,
            stage: Stage::Fill,
            modal: None,
        })
    }
}

impl<C: Clock, P, J: LaneJournal, T: TableStorage<BatchSlot, BatchLane<P, J>>> ExecutionPolicy<C, P>
    for BatchEngine<C, P, J, T>
{
    /// Reads the selected platform clock without sampling it.
    fn clock(&self) -> &C {
        self.driver.clock()
    }

    /// Borrows the platform clock for deterministic time advancement.
    fn clock_mut(&mut self) -> &mut C {
        self.driver.clock_mut()
    }
    /// Refreshes the platform clock before a coordinated stop calculation.
    fn refresh_clock<S: SchedulerStorage, E: EffectPolicy<Permits = P>>(
        &mut self,
        machine: &mut Machine<'_, S, E>,
    ) -> Result<(), ExecutionError> {
        self.driver.refresh_clock(machine)
    }

    /// Performs one batch operation with existing platform bindings.
    ///
    /// Sequential bindings invoke at most one callback. Parallel bindings can join one group.
    /// Machine turns retain their compiled work quota.
    /// Errors cancel retained unstarted tickets and release commands that the machine did not accept.
    /// Accepted work remains machine-owned for subsequent shutdown steps.
    fn step<
        S: SchedulerStorage,
        E: EffectPolicy<Permits = P>,
        G: AdmissionGate,
        F: FailureSignal,
    >(
        &mut self,
        machine: &mut Machine<'_, S, E>,
        gate: &mut G,
        signal: &F,
        bindings: &mut impl Bindings<P>,
    ) -> Result<DriverStep, ExecutionError> {
        self.check_stage_identity(machine, gate)?;
        let observed = signal.token();
        if signal.take_wake() {
            self.driver.sampled = false;
        }
        let mut entered = false;
        #[cfg(feature = "telemetry")]
        machine.observer.framework();
        let result = self.turn(machine, gate, signal, bindings, &mut entered);
        #[cfg(feature = "telemetry")]
        machine.observe_step(&result);
        match result {
            Ok(DriverStep::Pending { wait, .. }) => {
                self.driver.sampled = false;
                Ok(DriverStep::Pending {
                    wait,
                    registration: signal.register(observed),
                })
            }
            Err(error) => {
                machine.fail(error);
                signal.latch(machine.failure.unwrap_or(error));
                if entered {
                    release_binding_commands(bindings);
                }
                for lane in self.lanes.view_mut().values_mut() {
                    if let Some(ticket) = lane.ticket.take() {
                        machine.cancel_invocation(ticket)?;
                    }
                    Self::discard_report(lane, bindings);
                }
                if self.modal.take().is_some() {
                    machine.cancel_modal_check();
                }
                bindings.discard_batch_results();
                self.stage = Stage::Drain;
                Err(error)
            }
            other => other,
        }
    }
}

impl<C: Clock, P, J: LaneJournal, T: TableStorage<BatchSlot, BatchLane<P, J>>>
    BatchEngine<C, P, J, T>
{
    /// The owner can admit new input between batches. Keep the input producer
    /// blocked while workers settle or a failed batch releases its payloads.
    pub fn accepts_input(&self) -> bool {
        matches!(self.stage, Stage::Fill)
    }

    /// Rejects foreign resources before consuming a retained outcome or journal.
    fn check_stage_identity<S: SchedulerStorage, E: EffectPolicy<Permits = P>>(
        &self,
        machine: &Machine<'_, S, E>,
        gate: &mut impl AdmissionGate,
    ) -> Result<(), ExecutionError> {
        let lanes = self.lanes.view();
        match self.stage {
            Stage::Report(mut keys) => {
                Self::check_gate(machine, gate)?;
                if let Some(ticket) = keys.find_map(|slot| lanes[slot].ticket.as_ref()) {
                    machine.check_pending_invocation(ticket)?;
                }
            }
            Stage::Collect(mut keys) => {
                Self::check_gate(machine, gate)?;
                if let Some(key) = keys.find_map(|slot| lanes[slot].report.as_ref()) {
                    machine.check_returned_report(key)?;
                }
            }
            Stage::Import(keys) => {
                Self::check_gate(machine, gate)?;
                if self.modal.is_some() {
                    let slot = keys.peek().expect("preview owns an import lane");
                    let key = lanes[slot].report.as_ref().expect("preview owns a report");
                    machine.check_returned_report(key)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Confirms that the gate belongs to the supplied Machine.
    fn check_gate<S: SchedulerStorage, E: EffectPolicy<Permits = P>>(
        machine: &Machine<'_, S, E>,
        gate: &mut impl AdmissionGate,
    ) -> Result<(), ExecutionError> {
        if gate.matches_schedule(machine.image(), machine.profile().epoch) {
            Ok(())
        } else {
            Err(ExecutionError::StaleIdentity)
        }
    }

    /// Releases one lane's still-unaccepted result.
    fn discard_report(lane: &mut BatchLane<P, J>, bindings: &mut impl Bindings<P>) {
        lane.report = None;
        lane.parallel = None;
        for command in lane.commands.report().iter_mut().filter_map(Option::take) {
            release_command(bindings, command);
        }
    }

    /// Advances one callback or journal operation before requesting a machine turn.
    fn turn<
        S: SchedulerStorage,
        E: EffectPolicy<Permits = P>,
        G: AdmissionGate,
        F: FailureSignal,
    >(
        &mut self,
        machine: &mut Machine<'_, S, E>,
        gate: &mut G,
        signal: &F,
        bindings: &mut impl Bindings<P>,
        entered: &mut bool,
    ) -> Result<DriverStep, ExecutionError> {
        if !J::supports(machine.image().local().capacities.commands_per_invocation as usize) {
            return Err(ExecutionError::Capacity {
                resource: "batch driver journals",
            });
        }
        if !self.configured {
            machine.set_batch_width(self.width)?;
            self.configured = true;
        } else if machine.batch_width() != self.width as usize {
            return Err(ExecutionError::Invocation);
        }
        if let Some(error) = signal.failure() {
            machine.fail(error);
        }
        if !matches!(self.stage, Stage::Report(_))
            && !machine.skips_cleanup_clock()
            && machine.profile().physical_mapping
            && (!self.driver.sampled || machine.control_needs_clock())
        {
            self.driver.refresh_clock(machine)?;
        }
        match self.stage {
            Stage::Fill => self.advance(machine, gate, signal, bindings),
            Stage::Execute(keys, boundary) => {
                self.execute((keys, boundary), machine, gate, signal, bindings, entered)
            }
            Stage::Report(keys) => self.report(keys, machine, bindings),
            Stage::Collect(keys) => self.collect(keys, machine, gate, signal, bindings, entered),
            Stage::Import(keys) => self.import(keys, machine, gate, signal, bindings),
            Stage::Drain => self.drain(machine, gate, signal, bindings),
        }
    }

    /// Executes one lane or retains its ticket across a physical wait.
    fn execute<S: SchedulerStorage, E: EffectPolicy<Permits = P>>(
        &mut self,
        (keys, mut boundary): (Keys<BatchSlot>, BoundaryState),
        machine: &mut Machine<'_, S, E>,
        gate: &mut impl AdmissionGate,
        signal: &impl FailureSignal,
        bindings: &mut impl Bindings<P>,
        entered: &mut bool,
    ) -> Result<DriverStep, ExecutionError> {
        if machine.has_pending_control() || boundary == BoundaryState::Waiting {
            let step = self.advance(machine, gate, signal, bindings)?;
            if !matches!(step, DriverStep::Pending { .. }) {
                return Ok(step);
            }
            boundary = BoundaryState::Settled;
        }
        if bindings.supports_parallel_batch() {
            if let Some(step) = self.try_parallel(keys, boundary, machine, bindings)? {
                return Ok(step);
            }
            if let Some(error) = signal.failure() {
                machine.fail(error);
            }
        }
        let mut remaining = keys;
        let Some(slot) = remaining.next() else {
            self.stage = Stage::Import(self.lanes.view().keys());
            return Ok(DriverStep::Continue);
        };
        let Some(mut ticket) = self.lanes.view_mut()[slot].ticket.take() else {
            self.stage = Stage::Execute(remaining, BoundaryState::Unsettled);
            return Ok(DriverStep::Continue);
        };
        if machine.invocation_canceled(&ticket) {
            machine.cancel_invocation(ticket)?;
            self.stage = Stage::Execute(remaining, BoundaryState::Unsettled);
            return Ok(DriverStep::Continue);
        }
        let outcome = timing::invoke(
            &mut ticket,
            machine.image(),
            machine.profile(),
            &mut self.driver.timing,
            &mut self.driver.clock,
            |selected, ticket| {
                super::stage_callback(
                    machine,
                    signal,
                    bindings,
                    selected,
                    ticket.into(),
                    machine.image().enclave().reactions()[selected].effect_contract(),
                    entered,
                )
            },
        );
        match outcome {
            Ok(InvocationResult::Wait(release)) => {
                self.lanes.view_mut()[slot].ticket = Some(ticket);
                if let Some(sample) = self.driver.timing.last_sample() {
                    machine.observe_clock_after(sample, || signal.failure())?;
                }
                self.stage = Stage::Execute(keys, BoundaryState::Waiting);
                if boundary != BoundaryState::Settled {
                    return Ok(DriverStep::Continue);
                }
                Ok(DriverStep::Pending {
                    wait: WaitSet {
                        physical_release: Some(release),
                        active_invocation: true,
                        ..WaitSet::default()
                    },
                    registration: WaitRegistration::Ready,
                })
            }
            Ok(InvocationResult::Completed { actual, effect }) => {
                self.retain_return(
                    machine,
                    signal,
                    bindings,
                    Returned {
                        invocation: ticket,
                        actual,
                        effect,
                        error: None,
                    },
                    *entered,
                )?;
                self.stage = Stage::Execute(remaining, BoundaryState::Unsettled);
                Ok(DriverStep::Continue)
            }
            Err(error) => {
                machine.cancel_invocation(ticket)?;
                Err(error)
            }
        }
    }

    /// Selects a group whose callbacks share release timing and need no deadline decision.
    fn try_parallel<S: SchedulerStorage, E: EffectPolicy<Permits = P>>(
        &mut self,
        keys: Keys<BatchSlot>,
        boundary: BoundaryState,
        machine: &mut Machine<'_, S, E>,
        bindings: &mut impl Bindings<P>,
    ) -> Result<Option<DriverStep>, ExecutionError> {
        let lanes = self.lanes.view();
        let tickets = || keys.filter_map(|slot| lanes[slot].ticket.as_ref());
        let mut candidates = tickets();
        let Some(first) = candidates.next() else {
            return Ok(None);
        };
        let tag = first.tag();
        let level = machine.image().enclave().reactions()[first.reaction()].dependency_level();
        if candidates.next().is_none()
            || tickets().any(|ticket| {
                let reaction = ticket.reaction();
                ticket.tag() != tag
                    || machine.image().enclave().reactions()[reaction].dependency_level() != level
                    || machine.invocation_canceled(ticket)
                    || machine.image().local().reactions[reaction]
                        .deadline
                        .is_some()
                    || machine.image().enclave().reactions()[reaction].external_effect()
            })
        {
            return Ok(None);
        }
        if machine.profile().pacing == crate::execution::setup::Pacing::Native {
            self.driver.refresh_clock(machine)?;
            let sample = self
                .driver
                .timing
                .last_sample()
                .expect("accepted release sample");
            if sample.elapsed < tag.offset() {
                self.stage = Stage::Execute(keys, BoundaryState::Waiting);
                return Ok(Some(if boundary == BoundaryState::Settled {
                    DriverStep::Pending {
                        wait: WaitSet {
                            physical_release: Some(ClockSample {
                                epoch: sample.epoch,
                                elapsed: tag.offset(),
                            }),
                            active_invocation: true,
                            ..WaitSet::default()
                        },
                        registration: WaitRegistration::Ready,
                    }
                } else {
                    DriverStep::Continue
                }));
            }
        }
        #[cfg(feature = "telemetry")]
        machine.observer.reaction();
        let staged = bindings.stage_batch(machine, tickets());
        #[cfg(feature = "telemetry")]
        machine.observer.framework();
        if !staged {
            return Ok(None);
        }
        self.stage = Stage::Report(keys);
        Ok(Some(DriverStep::Continue))
    }

    /// Records all actual outcomes before any fallible journal conversion.
    fn report<S: SchedulerStorage, E: EffectPolicy<Permits = P>>(
        &mut self,
        mut keys: Keys<BatchSlot>,
        machine: &mut Machine<'_, S, E>,
        bindings: &mut impl Bindings<P>,
    ) -> Result<DriverStep, ExecutionError> {
        let Some(slot) = keys.next() else {
            self.stage = Stage::Collect(self.lanes.view().keys());
            return Ok(DriverStep::Continue);
        };
        let mut lanes = self.lanes.view_mut();
        let lane = &mut lanes[slot];
        if let Some(ticket) = &lane.ticket {
            let outcome = bindings
                .take_batch_outcome(slot)
                .ok_or(ExecutionError::Invocation)?;
            #[cfg(feature = "telemetry")]
            if !matches!(outcome.actual, ActualInvocation::Skipped) {
                machine.observer.completed(1);
            }
            let coordinates = (ticket.reaction(), ticket.tag());
            let ticket = lane.ticket.take().unwrap();
            let key = machine
                .record_return(Returned {
                    invocation: ticket,
                    actual: outcome.actual,
                    effect: outcome.effect,
                    error: None,
                })
                .map_err(|rejected| rejected.error)?;
            lane.report = Some(key);
            lane.parallel = Some((coordinates, outcome.actual));
        }
        self.stage = Stage::Report(keys);
        Ok(DriverStep::Continue)
    }

    /// Materializes one successful frame only after all outcomes reach the machine.
    fn collect<S: SchedulerStorage, E: EffectPolicy<Permits = P>>(
        &mut self,
        mut keys: Keys<BatchSlot>,
        machine: &mut Machine<'_, S, E>,
        gate: &mut impl AdmissionGate,
        signal: &impl FailureSignal,
        bindings: &mut impl Bindings<P>,
        entered: &mut bool,
    ) -> Result<DriverStep, ExecutionError> {
        if let Some(error) = machine.failure {
            return Err(error);
        }
        if machine.service_preview_stop(gate)? {
            if machine.aborting() {
                self.abort_unaccepted(machine, bindings);
            }
            return Ok(DriverStep::Continue);
        }
        let Some(slot) = keys.next() else {
            bindings.discard_batch_results();
            self.stage = Stage::Import(self.lanes.view().keys());
            return Ok(DriverStep::Continue);
        };
        if let Some((coordinates, actual)) = self.lanes.view_mut()[slot].parallel.take() {
            *entered = true;
            bindings.materialize_batch_result(slot, machine)?;
            let _ =
                prepare_binding_result(machine, signal, bindings, coordinates, actual, false, None);
            if let Some(error) = machine.failure {
                return Err(error);
            }
            self.stage_commands(slot, machine, bindings)?;
        }
        self.stage = Stage::Collect(keys);
        Ok(DriverStep::Continue)
    }

    /// Records the actual outcome before the driver takes the callback's commands.
    fn retain_return<S: SchedulerStorage, E: EffectPolicy<Permits = P>>(
        &mut self,
        machine: &mut Machine<'_, S, E>,
        signal: &impl FailureSignal,
        bindings: &mut impl Bindings<P>,
        returned: Returned<P>,
        entered: bool,
    ) -> Result<(), ExecutionError> {
        let ticket = &returned.invocation;
        let (slot, reaction, tag) = (ticket.slot(), ticket.reaction(), ticket.tag());
        let actual = returned.actual;
        let key = machine
            .record_return(returned)
            .map_err(|rejected| rejected.error)?;
        self.lanes.view_mut()[slot].report = Some(key);
        if let Some(error) = signal.failure() {
            // No earlier machine failure permits this callback to start.
            machine.failure = Some(error);
        }
        if let Some(sample) = self.driver.timing.last_sample() {
            machine.observe_clock_after(sample, || signal.failure())?;
        }
        if entered {
            let _ = prepare_binding_result(
                machine,
                signal,
                bindings,
                (reaction, tag),
                actual,
                false,
                None,
            );
        }
        if let Some(error) = machine.failure {
            return Err(error);
        }
        self.stage_commands(slot, machine, bindings)
    }

    /// Moves materialized command handles into the selected dispatch lane.
    fn stage_commands<S: SchedulerStorage, E: EffectPolicy<Permits = P>>(
        &mut self,
        slot: BatchSlot,
        machine: &Machine<'_, S, E>,
        bindings: &mut impl Bindings<P>,
    ) -> Result<(), ExecutionError> {
        let bound = machine.image().local().capacities.commands_per_invocation as usize;
        self.lanes.view_mut()[slot]
            .commands
            .stage(bindings.commands(), bound)
    }

    /// Imports the next lane after all earlier lanes retire.
    fn import<S: SchedulerStorage, E: EffectPolicy<Permits = P>, B: Bindings<P>>(
        &mut self,
        mut keys: Keys<BatchSlot>,
        machine: &mut Machine<'_, S, E>,
        gate: &mut impl AdmissionGate,
        signal: &impl FailureSignal,
        bindings: &mut B,
    ) -> Result<DriverStep, ExecutionError> {
        if let Some(error) = machine.failure {
            return Err(error);
        }
        if machine.service_preview_stop(gate)? {
            if machine.aborting() {
                self.abort_unaccepted(machine, bindings);
            }
            return Ok(DriverStep::Continue);
        }
        let Some(slot) = keys.next() else {
            self.stage = Stage::Drain;
            return self.drain(machine, gate, signal, bindings);
        };

        let mut settled = None;
        loop {
            let mut lanes = self.lanes.view_mut();
            let lane = &mut lanes[slot];
            let Some(key) = &lane.report else {
                break;
            };
            if self.modal.is_none() {
                self.modal = machine.begin_modal_check(key)?;
            }
            if let Some(check) = &mut self.modal {
                if !check.is_done() {
                    // A retry after advancing the machine has already spent its grant.
                    if settled.is_none() {
                        machine.advance_modal_check(check);
                    }
                    return Ok(DriverStep::Continue);
                }
            }
            let commands = lane.commands.report();
            let end = commands
                .iter()
                .rposition(Option::is_some)
                .map_or(0, |i| i + 1);
            let commands = &mut commands[..end];
            if machine.import_result(
                key,
                ResultCommands::Borrowed(commands),
                self.modal.as_ref(),
                || signal.failure(),
            )? == ImportStatus::Accepted
            {
                self.modal = None;
                lane.report = None;
                break;
            }
            if let Some(step) = settled {
                return Ok(step);
            }
            let step = self.advance(machine, gate, signal, bindings)?;
            // A verification stop can close admission inside the same work grant.
            // The remaining journals still belong to their lanes.
            if B::VERIFY && machine.aborting() {
                self.abort_unaccepted(machine, bindings);
                return Ok(step);
            }
            if !matches!(
                step,
                DriverStep::Pending {
                    wait: WaitSet {
                        active_invocation: true,
                        routes: false,
                        input: false,
                        physical_release: None,
                        capacity: false,
                        effects: _,
                        lifecycle: false,
                    },
                    ..
                }
            ) {
                return Ok(step);
            }
            // Retirement can expose the next journal without an external wake.
            settled = Some(step);
        }
        self.stage = Stage::Import(keys);
        Ok(DriverStep::Continue)
    }

    /// Discards caller-owned journals after abort closes admission.
    fn abort_unaccepted<S: SchedulerStorage, E: EffectPolicy<Permits = P>>(
        &mut self,
        machine: &mut Machine<'_, S, E>,
        bindings: &mut impl Bindings<P>,
    ) {
        if self.modal.take().is_some() {
            machine.cancel_modal_check();
        }
        for lane in self.lanes.view_mut().values_mut() {
            Self::discard_report(lane, bindings);
        }
        bindings.discard_batch_results();
        self.stage = Stage::Drain;
    }

    /// Waits for accepted journals to retire before the next batch.
    fn drain<S: SchedulerStorage, E: EffectPolicy<Permits = P>>(
        &mut self,
        machine: &mut Machine<'_, S, E>,
        gate: &mut impl AdmissionGate,
        signal: &impl FailureSignal,
        bindings: &mut impl Bindings<P>,
    ) -> Result<DriverStep, ExecutionError> {
        if machine.active_invocations() == 0 {
            self.stage = Stage::Fill;
        }
        let step = self.advance(machine, gate, signal, bindings)?;
        // Advance can retire the last invocation and return a timer wait in
        // the same turn. Let the owner service input before that timer fires.
        if matches!(step, DriverStep::Pending { .. })
            && matches!(self.stage, Stage::Drain)
            && machine.active_invocations() == 0
        {
            self.stage = Stage::Fill;
        }
        Ok(step)
    }

    /// Handles the machine's existing route, release, dispatch, and wait transitions.
    fn advance<
        S: SchedulerStorage,
        E: EffectPolicy<Permits = P>,
        G: AdmissionGate,
        F: FailureSignal,
        B: Bindings<P>,
    >(
        &mut self,
        machine: &mut Machine<'_, S, E>,
        gate: &mut G,
        signal: &F,
        bindings: &mut B,
    ) -> Result<DriverStep, ExecutionError> {
        // Consume the handoff in place. Only dispatch needs an exported invocation ticket.
        let mut output = StepOutput::new();
        if B::CAPTURE || B::VERIFY {
            machine.advance_handoff_with_signal(
                gate,
                signal,
                &mut output,
                &mut (&mut *bindings, signal),
            )?;
        } else {
            machine.advance_handoff_with_signal(gate, signal, &mut output, &mut ())?;
        }
        match output.take() {
            Handoff::Invoke { slot, permits } => {
                self.lanes.view_mut()[slot].ticket = Some(machine.export_ticket(slot, permits));
                self.stage = Stage::Fill;
            }
            Handoff::Release(payload) => bindings.release(payload),
            Handoff::Publish(ticket) => {
                bindings.publish_route(ticket, machine, &mut self.driver.clock)?;
                machine.accept_publication(ticket)?;
            }
            Handoff::Terminal(Terminal::Failed(error)) if machine.active_invocations() > 0 => {
                return Err(error)
            }
            Handoff::Terminal(terminal) => return Ok(DriverStep::Terminal(terminal)),
            Handoff::Pending(wait) => {
                if matches!(self.stage, Stage::Fill) && machine.active_invocations() > 0 {
                    machine.seal_batch();
                    self.stage = Stage::Execute(self.lanes.view().keys(), BoundaryState::Settled);
                    return Ok(DriverStep::Continue);
                }
                if machine.needs_driver_release() {
                    let release = bindings.release_driver();
                    machine.driver_release(release)?;
                    if release == DriverRelease::Complete {
                        return Ok(DriverStep::Continue);
                    }
                }
                return Ok(DriverStep::Pending {
                    wait,
                    registration: WaitRegistration::Ready,
                });
            }
            Handoff::Continue => {}
        }
        if matches!(self.stage, Stage::Fill) && machine.batch_ready_for_execution() {
            machine.seal_batch();
            // Owned callbacks need no proof; a physical wait still settles the boundary before sleep.
            self.stage = Stage::Execute(self.lanes.view().keys(), BoundaryState::Unsettled);
        }
        Ok(DriverStep::Continue)
    }
}
