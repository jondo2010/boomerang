//! A cooperative execution loop between a local machine and its platform bindings.
//!
//! [`Driver`](crate::execution::driver::Driver) owns a clock, its accepted timing evidence, and at most one callback handoff.
//! Each [`ExecutionPolicy::step`](crate::execution::driver::ExecutionPolicy::step) runs a bounded machine turn.
//! [`Bindings`](crate::execution::driver::Bindings) supplies callback access, a bounded command journal, payload release, and final device release.
//! The driver runs callbacks and releases payloads outside admission-gate closures.
//!
//! The driver and [`Machine::advance`](crate::sched::machine::Machine::advance) use the same machine transitions.
//! Its work quota limits scheduler bookkeeping, while cursors retain unfinished operations for the next turn.
//! Several turns can process the same logical tag.
//! A driver step wraps one such turn and handles its ownership handoff through platform bindings.
//! The driver can start a newly issued callback or resume one held for physical release.
//! The machine applies accepted commands within its remaining quota. Later turns resume unfinished work.
//! A physical wait first finishes the machine's bounded progress proof and outbound route announcements.
//! A retained callback resumes after that boundary settles, so periodic producers release downstream work before the next callback.
//!
//! Repeat a `Continue` result while the caller's execution budget permits.
//! For `Pending`, inspect both the wait prerequisites and the registration result.
//! A ready registration requires an immediate prerequisite check; an armed registration permits platform-specific waiting.
//! `Terminal` reports the machine's retained graceful, idle, abort, or failure classification.
//! This module does not create threads or block on a platform wait primitive.
//!
//! [`BatchDriver`](crate::execution::driver::BatchDriver) exercises the same machine with multiple outstanding tickets at one compiler dependency level.
//! It retains a separate bounded journal per lane. The binding selects sequential or parallel dispatch.
//! The driver owns callback completion and lends the selected callback its tag and effect permits.
//! A physical wait retains the issued invocation identity until release or cancellation.
//! Custom executors receive checked tickets from [`Machine::advance`](crate::sched::machine::Machine::advance) for later completion or cancellation.
//! Callback return records the reaction outcome. Route publication and simulator-step completion have separate owners.
//!
//! Errors enter the machine's failure accounting and the independent failure signal.
//! The returned operation error can differ from an earlier first cause retained by that signal.
//!
//! The term driver here means the local execution adapter, not an application device or a simulator's integration algorithm.
//! Its bindings translate selected reaction identities into concrete reactor callbacks.
//! A binding connects compiled identities to concrete application code, values, or platform operations.
//! Generic interfaces let the same step algorithm use different clocks, storage, effect policies, admission gates, failure signals, and callback bindings.
//! A future simulator driver selects communication policy outside this loop; this type neither negotiates simulation steps nor publishes source frontiers.

use super::{
    failure::{FailureSignal, WaitRegistration},
    invocation::{
        ActualInvocation, CallbackOutcome, Command, CommandEffect, ImportStatus, Invocation,
        ReportKey, ResultCommands, Returned,
    },
    timing::{self, Clock, InvocationResult, TimingState},
};
use crate::{
    error::ExecutionError,
    sched::{
        admission::AdmissionGate,
        effects::{EffectPolicy, OutputOutcome},
        lifecycle::DriverRelease,
        machine::*,
        modes::TransitionCheck,
    },
    storage::{
        scheduler::SchedulerStorage, BatchSlot, CurrentPortDestination, CurrentPortPublished,
        PayloadHandle,
    },
    time::{ClockSample, Tag},
};
use boomerang_runtime_types::image::{EffectContract, PortIndex, ReactionIndex};

mod result;
mod storage;
pub use result::{invoke_staged, staged_result, CallbackResult};
pub use storage::{CallbackPool, CallbackStorage, PreparedCallbackStorage};

mod batch;
mod frames;
pub use batch::{BatchDriver, BatchEngine, BatchLane, LaneJournal};
pub use frames::{CallbackFrame, FrameBindings, FrameSession};

#[cfg(test)]
mod test;

/// A logical profile's explicit absence of a physical clock.
pub struct NoClock;

impl Clock for NoClock {
    /// Rejects a physical clock read in a purely logical profile.
    fn sample(&mut self) -> Result<ClockSample, ExecutionError> {
        Err(ExecutionError::Timing)
    }
}

/// Borrowed callback inputs. The driver retains ownership of the invocation row.
pub struct CallbackAccess<'a, P> {
    /// Row that retains the dispatch sequence during callback execution.
    #[cfg(feature = "diagnostics")]
    slot: BatchSlot,
    /// Ordinary reaction before deadline selection.
    reaction: ReactionIndex,
    /// Logical time of the issued callback.
    tag: Tag,
    /// Operation permits reserved for this callback.
    pub permits: &'a mut P,
}

impl<P> CallbackAccess<'_, P> {
    /// Returns the ordinary reaction before deadline-handler selection.
    pub fn reaction(&self) -> ReactionIndex {
        self.reaction
    }
    /// Returns the logical tag selected for this invocation.
    pub fn tag(&self) -> Tag {
        self.tag
    }
}

impl<'a, P> From<&'a mut Invocation<P>> for CallbackAccess<'a, P> {
    fn from(ticket: &'a mut Invocation<P>) -> Self {
        Self {
            #[cfg(feature = "diagnostics")]
            slot: ticket.slot(),
            reaction: ticket.reaction(),
            tag: ticket.tag(),
            permits: &mut ticket.permits,
        }
    }
}

/// Access to the current inputs and accepted output of one exclusive logical invocation.
pub struct LogicalInvocation<'a, 'i, S: SchedulerStorage, E: EffectPolicy, F: FailureSignal> {
    /// Scheduler that owns the current inputs and accepts direct output.
    machine: &'a mut Machine<'i, S, E>,
    /// Retains a rejection before the callback releases its values.
    signal: &'a F,
    /// Effect permissions for this invocation.
    permits: &'a mut E::Permits,
    /// Reaction selected for the logical body.
    reaction: ReactionIndex,
    /// Batch row that owns the callback result.
    slot: BatchSlot,
    /// Work quota available for direct publication.
    remaining: u32,
    /// Receives the unused quota when the machine accepts output.
    accepted: &'a mut Option<u32>,
}

impl<S: SchedulerStorage, E: EffectPolicy, F: FailureSignal> LogicalInvocation<'_, '_, S, E, F> {
    /// Reads scheduler input identities while the generated frame borrows its values.
    pub fn machine(&self) -> &Machine<'_, S, E> {
        self.machine
    }
    /// Returns the reaction selected by the canonical row.
    pub fn reaction(&self) -> ReactionIndex {
        self.reaction
    }
    /// Returns the current logical tag.
    pub fn tag(&self) -> Tag {
        self.machine.current.expect("issued logical body")
    }
    /// Retains a callback rejection before any rejected value is destroyed.
    pub fn reject(&self, error: ExecutionError) {
        self.signal.latch(error);
    }

    /// Collects a typed output. A leading port write can transfer directly to its destination during this turn.
    #[allow(clippy::too_many_arguments)]
    pub fn collect_output<T, V, B, const FIRST: u32, const N: usize, const C: usize>(
        mut self,
        mut outcome: CallbackOutcome,
        port: PortIndex,
        mut output: super::context::OutputSlot<T>,
        pool: &mut crate::storage::PayloadPool<V, B>,
        ports: &mut crate::storage::CurrentPorts<T, FIRST, N>,
        staging: &mut super::context::Staging<V, C>,
        encode: impl FnOnce(T) -> V,
    ) -> Result<CallbackOutcome, ExecutionError>
    where
        B: crate::storage::TableStorage<crate::storage::PayloadSlot, crate::storage::Slot<V>>,
    {
        if self.remaining != 0
            && !outcome.failed
            && outcome.effect == OutputOutcome::NotReported
            && self.signal.failure().is_none()
        {
            self.publish_leading_output(port, &mut output, pool, ports, staging)?;
        }
        if let Err(_value) = staging.collect_output(port, &mut output, encode) {
            self.reject(
                super::invocation::callback_failure(&outcome, None)
                    .unwrap_or(ExecutionError::Invocation),
            );
            outcome.failed = true;
        }
        Ok(outcome)
    }
    /// Accepts an empty logical result on the issued row before returning to the driver.
    pub fn finish_staged<V, const C: usize>(
        self,
        outcome: CallbackOutcome,
        staging: &super::context::Staging<V, C>,
    ) -> Result<CallbackOutcome, ExecutionError> {
        if staging.is_empty()
            && !outcome.failed
            && outcome.effect == OutputOutcome::NotReported
            && self.signal.failure().is_none()
        {
            self.machine
                .accept_owned_body(self.slot, ResultPlan::Empty, || self.signal.failure())?;
            *self.accepted = Some(0);
            if self.remaining != 0 {
                self.machine.retire_local_result(self.slot)?;
            }
        }
        Ok(outcome)
    }

    /// Shares publication across outputs with the same concrete storage and value type.
    #[inline(never)]
    fn publish_leading_output<T, V, B, const FIRST: u32, const N: usize, const C: usize>(
        &mut self,
        port: PortIndex,
        output: &mut super::context::OutputSlot<T>,
        pool: &mut crate::storage::PayloadPool<V, B>,
        ports: &mut crate::storage::CurrentPorts<T, FIRST, N>,
        staging: &mut super::context::Staging<V, C>,
    ) -> Result<(), ExecutionError>
    where
        B: crate::storage::TableStorage<crate::storage::PayloadSlot, crate::storage::Slot<V>>,
    {
        if !staging.is_empty() && !self.machine.can_stage_result() {
            return Ok(());
        }
        let Some(value) = staging.take_leading_output(output) else {
            return Ok(());
        };
        let plan = (|| {
            self.machine.preflight_local_port(self.reaction, port)?;
            let plan = if staging.is_empty() {
                ResultPlan::Empty
            } else {
                if !pool.has_capacity(1 + staging.payload_count()) {
                    return Err(ExecutionError::Invocation);
                }
                self.machine
                    .preflight_port_suffix(self.reaction, &mut staging.effects())?
            };
            Ok(plan)
        })();
        let prepared = plan.and_then(|plan| {
            crate::storage::PreparedPortWrite::new(
                pool,
                ports,
                self.machine.profile().epoch,
                port,
                self.machine.port_value(port),
            )
            .map(|write| (plan, write))
        });
        let (plan, write) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                self.reject(error);
                self.machine.fail(self.signal.failure().unwrap_or(error));
                return Ok(());
            }
        };
        // The leading value transfers now. The canonical row retains the suffix across turns.
        self.machine
            .accept_owned_body(self.slot, plan, || self.signal.failure())
            .inspect_err(|error| {
                if self.signal.failure().is_none() {
                    self.signal.latch(*error);
                }
                let rejected = self.machine.take_rejected_command();
                debug_assert!(rejected.is_none());
            })?;
        let remaining = self.machine.finish_port_write(
            self.slot,
            port,
            write,
            value,
            self.remaining - 1,
            || self.signal.failure(),
        )?;
        *self.accepted = Some(remaining);
        Ok(())
    }
}

/// Actual return from one callback selected for platform batch dispatch.
#[derive(Clone, Copy)]
pub struct BatchCallbackOutcome {
    /// Whether a body ran and its actual outcome.
    pub actual: ActualInvocation,
    /// Direct device evidence reported by the callback.
    pub effect: OutputOutcome,
}

/// Application and device operations for [`Driver`].
///
/// `boomerang_codegen` implements `Bindings<()>` on each generated Enclave's `ApplicationBindings` type.
/// That type owns the concrete reactor states, payload pools, and callback dispatch.
/// Platform binding wrappers forward these operations and can add callback supervision.
///
/// The implementation owns application state, concrete payload pools, and the callback's bounded command slots.
/// It executes the selected body or handler, reports actual outcomes, and releases returned payload handles.
/// It retains commands that completion rejects until the driver releases their payloads.
/// Rejection does not reverse any reported physical commitment.
pub trait Bindings<P> {
    /// Enable accepted occurrence reporting for a closed logical run.
    const CAPTURE: bool = false;
    /// Enable verification points for a closed logical run with no external arrivals.
    /// This also enables accepted occurrence reporting and replaces the legacy guard.
    const VERIFY: bool = false;
    /// Restore an external replay cutoff even when a graceful request arrives earlier.
    const EXTERNAL_CUTOFF: bool = false;
    /// Bound verification independently of application shutdown.
    /// An included limit permits all work at its tag. An excluded limit permits none.
    /// At the limit the machine drains as an abort without injecting shutdown reactions.
    fn verification_limit(&self) -> core::ops::Bound<Tag> {
        core::ops::Bound::Unbounded
    }
    /// Return a break to cancel unstarted work without an execution failure.
    /// The driver checks the decision outside the admission gate. The binding retains the reason.
    /// A limit always stops execution, even if the final check returns continue.
    fn verify(&mut self, _: Verification) -> Result<core::ops::ControlFlow<()>, ExecutionError> {
        Ok(core::ops::ControlFlow::Continue(()))
    }
    /// Exclusive verification boundary. An application stop at or before this tag takes precedence.
    fn guard(&self) -> Option<Tag> {
        None
    }
    /// Consume one accepted occurrence outside the admission gate.
    fn accepted<S: SchedulerStorage, E: EffectPolicy<Permits = P>>(
        &mut self,
        _: Accepted,
        _: &Machine<'_, S, E>,
    ) -> Result<(), ExecutionError> {
        Ok(())
    }

    /// Selects the optional platform dispatcher for independent logical callbacks.
    fn supports_parallel_batch(&self) -> bool {
        false
    }

    /// Executes the supplied live tickets and retains one outcome per slot.
    ///
    /// The driver supplies a single tag and compiler dependency level.
    /// It checks physical release first and excludes deadline and direct-effect callbacks.
    /// Return false only if no callback started and no journal remains.
    fn stage_batch<'a, S: SchedulerStorage, E: EffectPolicy<Permits = P>>(
        &mut self,
        _machine: &Machine<'_, S, E>,
        _tickets: impl Iterator<Item = &'a Invocation<P>>,
    ) -> bool
    where
        P: 'a,
    {
        false
    }

    /// Returns one actual outcome after batch dispatch, without consuming its journal.
    fn take_batch_outcome(&mut self, _slot: BatchSlot) -> Option<BatchCallbackOutcome> {
        None
    }

    /// Selects the batch journal returned by the next call to `result`.
    fn select_batch_result(&mut self, _slot: BatchSlot) {}

    /// Convert typed results only after all worker outcomes have been recorded.
    /// A failed reservation rejects the batch without replaying any callback.
    fn materialize_batch_result<S: SchedulerStorage, E: EffectPolicy<Permits = P>>(
        &mut self,
        slot: BatchSlot,
        _machine: &Machine<'_, S, E>,
    ) -> Result<(), ExecutionError> {
        self.select_batch_result(slot);
        Ok(())
    }

    /// Releases unaccepted batch journals after the driver records actual outcomes.
    fn discard_batch_results(&mut self) {}

    /// Confirms that the binding's direct port slots start empty and belong to this execution.
    ///
    /// Return `None` for pooled bindings. An incompatible direct binding uses pooled
    /// result transfer so that existing values stay with their original owner.
    fn direct_ports_match(&self, _epoch: crate::time::ExecutionEpoch) -> Option<bool> {
        None
    }

    /// Executes with paired current-tag input storage. The machine alone issues this permission.
    fn stage_with_direct_ports<
        S: SchedulerStorage,
        E: EffectPolicy<Permits = P>,
        F: FailureSignal,
    >(
        &mut self,
        invocation: LogicalInvocation<'_, '_, S, E, F>,
    ) -> Result<CallbackOutcome, ExecutionError> {
        let access = CallbackAccess {
            #[cfg(feature = "diagnostics")]
            slot: invocation.slot,
            reaction: invocation.reaction,
            tag: invocation.tag(),
            permits: invocation.permits,
        };
        Ok(
            self.stage_result(invocation.reaction, access, invocation.machine, |error| {
                invocation.signal.latch(error)
            }),
        )
    }

    /// Executes the callback and retains its output until the worker accepts or discards it.
    /// Report collection failures through `reject` before destroying rejected output.
    fn stage_result<S: SchedulerStorage, E: EffectPolicy<Permits = P>>(
        &mut self,
        selected: ReactionIndex,
        access: CallbackAccess<'_, P>,
        machine: &Machine<'_, S, E>,
        _reject: impl FnMut(ExecutionError),
    ) -> CallbackOutcome {
        self.invoke(selected, access, machine)
    }

    /// Borrows the callback output until the driver accepts or rejects it.
    /// Bindings that write command handles during invocation need no preparation.
    fn result(&mut self) -> impl CallbackResult + '_ {
        // The command slots already contain the materialized result.
    }

    /// Retains a result with exactly one local port write after validation and backing checks.
    ///
    /// Return the validator's receipt on success. Return `Ok(None)` for other result shapes.
    fn retain_single_port<R>(
        &self,
        _validate: impl FnOnce(PortIndex) -> Result<R, ExecutionError>,
    ) -> Result<Option<R>, ExecutionError> {
        Ok(None)
    }

    /// Checks backing capacity and opts into one-at-a-time publication of retained values.
    ///
    /// A successful opt-in keeps the checked result in the binding until the machine requests each slot.
    fn retain_typed_result(&self) -> Result<bool, ExecutionError> {
        Ok(false)
    }

    /// Publishes the accepted port value through its machine destination.
    ///
    /// `remaining` includes the requested slot. Return `Ok(None)` without
    /// consuming a slot to use [`Self::take_typed_command`].
    /// Check the staged destination before installation.
    /// Notify `reject` before destroying a rejected value.
    fn take_typed_port(
        &mut self,
        _destination: CurrentPortDestination<'_>,
        _remaining: usize,
        _reject: impl FnMut(ExecutionError),
    ) -> Result<Option<CurrentPortPublished>, ExecutionError> {
        Ok(None)
    }

    /// Moves one accepted slot. `remaining` includes the requested slot.
    ///
    /// On rejection, notify `reject` before dropping any value and leave the later slots retained.
    fn take_typed_command(
        &mut self,
        _remaining: usize,
        _reject: impl FnMut(ExecutionError),
    ) -> Result<Command, ExecutionError> {
        Err(ExecutionError::Invocation)
    }

    /// Transfers one retained route ticket through a checked destination adapter.
    ///
    /// Success means destination accounting already owns the corresponding obligation.
    fn publish_route<S: SchedulerStorage, E: EffectPolicy<Permits = P>, C: Clock>(
        &mut self,
        _ticket: crate::sched::routes::RoutePublication,
        _machine: &Machine<'_, S, E>,
        _clock: &mut C,
    ) -> Result<(), ExecutionError> {
        Err(ExecutionError::Invocation)
    }
    /// Runs the selected callback with read-only access to scheduler input identities.
    ///
    /// `selected` identifies the body or replacement handler that must run.
    /// `invocation.reaction()` still identifies the ordinary reaction originally selected by the machine.
    /// The binding borrows current-tag handles through [`Machine::action_value`] or [`Machine::port_value`].
    /// It resolves those handles through [`PayloadPool::get`](crate::storage::PayloadPool::get) to obtain concrete action or port values.
    /// It invokes the callback against the reactor application state that the binding owns.
    /// The binding stages commands in its own journal and returns only the callback's actual immediate outcome.
    fn invoke<S: SchedulerStorage, E: EffectPolicy<Permits = P>>(
        &mut self,
        selected: ReactionIndex,
        invocation: CallbackAccess<'_, P>,
        machine: &Machine<'_, S, E>,
    ) -> CallbackOutcome;
    /// Borrows the command slots produced by the most recent callback.
    ///
    /// The driver submits this slice with the actual invocation report.
    /// Accepted transfer empties occupied slots. The driver releases rejected payloads before it returns the error.
    fn commands(&mut self) -> &mut [Option<Command>];
    /// Consumes one payload ownership handle returned by the machine.
    ///
    /// The binding removes the concrete value from its backing storage. Destruction occurs outside the admission gate.
    /// Dropping the handle alone does not release that pool value.
    fn release(&mut self, payload: PayloadHandle);
    /// Checks whether the binding has completed its declared graceful-release obligations.
    ///
    /// `Pending` requires a later platform wake and another check.
    /// The machine waits for `Complete` after its logical shutdown work and applicable effect accounting.
    fn release_driver(&mut self) -> DriverRelease {
        DriverRelease::Complete
    }
}

/// Releases rejected command payloads through the binding that still owns them.
fn release_command<P>(bindings: &mut impl Bindings<P>, command: Command) {
    match command {
        Command::Schedule {
            payload: Some(payload),
            ..
        }
        | Command::SetPort { payload, .. } => bindings.release(payload),
        _ => {}
    }
}

/// Releases the untransferred part of one callback's bounded journal.
fn release_binding_commands<P>(bindings: &mut impl Bindings<P>) {
    bindings.result().discard();
    for index in 0..bindings.commands().len() {
        if let Some(command) = bindings.commands()[index].take() {
            release_command(bindings, command);
        }
    }
}

impl<P, B: Bindings<P>, F: FailureSignal> RetainedResults<P> for (&mut B, &F) {
    const CAPTURE: bool = B::CAPTURE || B::VERIFY;
    const VERIFY: bool = B::VERIFY;
    const EXTERNAL_CUTOFF: bool = B::EXTERNAL_CUTOFF;
    fn verification_limit(&self) -> core::ops::Bound<Tag> {
        self.0.verification_limit()
    }
    fn verify(
        &mut self,
        event: Verification,
    ) -> Result<core::ops::ControlFlow<()>, ExecutionError> {
        self.0.verify(event)
    }
    fn guard(&self) -> Option<Tag> {
        self.0.guard()
    }
    fn accepted<S: SchedulerStorage, E: EffectPolicy<Permits = P>>(
        &mut self,
        event: Accepted,
        machine: &Machine<'_, S, E>,
    ) -> Result<(), ExecutionError> {
        self.0.accepted(event, machine)
    }

    fn release_current(
        &mut self,
        value: PayloadHandle,
    ) -> Result<Option<ExecutionError>, PayloadHandle> {
        self.0.release(value);
        Ok(self.1.failure())
    }

    fn publish_port(
        &mut self,
        destination: CurrentPortDestination<'_>,
        remaining: usize,
    ) -> Result<Option<CurrentPortPublished>, ExecutionError> {
        self.0
            .take_typed_port(destination, remaining, |error| self.1.latch(error))
    }

    fn failure_after_release(&self) -> Option<ExecutionError> {
        self.1.failure()
    }
    fn publish(&mut self, remaining: usize) -> Result<Command, ExecutionError> {
        self.0
            .take_typed_command(remaining, |error| self.1.latch(error))
    }
    fn discard(&mut self, remaining: usize) -> Result<(), ExecutionError> {
        self.0.result().discard_command(remaining)
    }
}

/// Checks retained failure before adapting a typed callback result.
fn prepare_binding_result<P, S: SchedulerStorage, E: EffectPolicy<Permits = P>>(
    machine: &mut Machine<'_, S, E>,
    signal: &impl FailureSignal,
    bindings: &mut impl Bindings<P>,
    coordinates: (ReactionIndex, Tag),
    actual: ActualInvocation,
    ordered: bool,
    checked: Option<&TransitionCheck>,
) -> Option<ResultPlan> {
    let result = (|| {
        if let Some(error) = signal.failure().or(machine.failure) {
            return Err(error);
        }
        let store_plan = ordered && machine.can_stage_result();
        let mut validation = None;
        let preflight = bindings.result().preflight(|effects| {
            let result = machine.preflight_result(
                coordinates,
                actual,
                ordered,
                store_plan,
                effects,
                checked,
            );
            validation = Some(result);
            result.map(|_| ())
        });
        let plan = validation.transpose()?.flatten();
        preflight?;
        if let Some(error) = signal.failure() {
            return Err(error);
        }
        if let Some(capacity) = plan {
            if machine.can_retain_typed_result() && bindings.retain_typed_result()? {
                return Ok(Some(ResultPlan::Journal(capacity)));
            }
            let count = machine.provisional_count();
            let mut next = 0;
            let streamed = bindings.result().prepare_into(
                |command| {
                    machine.stage_command(next, command)?;
                    next += 1;
                    Ok(())
                },
                |error| signal.latch(error),
            )?;
            if streamed {
                if next != count {
                    return Err(ExecutionError::Invocation);
                }
                return Ok(Some(ResultPlan::Journal(capacity)));
            }
            if next != 0 {
                return Err(ExecutionError::Invocation);
            }
            // Compatibility adapters leave only metadata. Discard it before borrowing their slots.
            let rejected = machine.take_rejected_command();
            debug_assert!(rejected.is_none());
        }
        bindings.result().prepare(|error| signal.latch(error))?;
        Ok(None)
    })();
    match result {
        Ok(plan) => plan,
        Err(error) => {
            if signal.failure().is_none() {
                signal.latch(error);
            }
            machine.fail(signal.failure().unwrap_or(error));
            None
        }
    }
}

/// Publishes any failure reported by the callback before result preparation starts.
fn stage_callback<P, S: SchedulerStorage, E: EffectPolicy<Permits = P>>(
    machine: &Machine<'_, S, E>,
    signal: &impl FailureSignal,
    bindings: &mut impl Bindings<P>,
    selected: ReactionIndex,
    access: CallbackAccess<'_, P>,
    external_effect: Option<EffectContract>,
    entered: &mut bool,
) -> CallbackOutcome {
    *entered = true;
    let reject = |error| signal.latch(error);
    #[cfg(feature = "telemetry")]
    machine.observer.reaction();
    #[cfg(feature = "diagnostics")]
    let trace = machine.callback_trace(access.slot, selected, access.tag);
    #[cfg(feature = "diagnostics")]
    trace.record("enter");
    let outcome = bindings.stage_result(selected, access, machine, reject);
    #[cfg(feature = "diagnostics")]
    trace.record(if outcome.failed { "failed" } else { "return" });
    #[cfg(feature = "telemetry")]
    machine.observer.completed(1);
    if let Some(error) = crate::execution::invocation::callback_failure(&outcome, external_effect) {
        signal.latch(error);
    }
    outcome
}

/// Submits a completed callback's result and releases any provisional commands rejected at acceptance.
fn submit_result<'i, P, S: SchedulerStorage, E: EffectPolicy<Permits = P>>(
    machine: &mut Machine<'i, S, E>,
    signal: &impl FailureSignal,
    bindings: &mut impl Bindings<P>,
    coordinates: (ReactionIndex, Tag),
    actual: ActualInvocation,
    (entered, checked): (bool, Option<&TransitionCheck>),
    complete: impl FnOnce(&mut Machine<'i, S, E>, ResultCommands<'_>) -> Result<(), ExecutionError>,
) -> Result<(), ExecutionError> {
    let plan = if entered {
        prepare_binding_result(
            machine,
            signal,
            bindings,
            coordinates,
            actual,
            true,
            checked,
        )
    } else {
        None
    };
    let provisional = entered && (plan.is_some() || machine.has_provisional_commands());
    let commands = if provisional {
        ResultCommands::Provisional(plan)
    } else {
        ResultCommands::Borrowed(bindings.commands())
    };
    if let Err(error) = complete(machine, commands) {
        if provisional {
            if signal.failure().is_none() {
                signal.latch(machine.failure.unwrap_or(error));
            }
            while let Some(command) = machine.take_rejected_command() {
                release_command(bindings, command);
            }
        }
        return Err(error);
    }
    Ok(())
}

/// Runs a freshly issued logical body directly from its canonical machine row.
#[inline(always)]
fn run_owned_body<P, S: SchedulerStorage, E: EffectPolicy<Permits = P>, B: Bindings<P>>(
    machine: &mut Machine<'_, S, E>,
    signal: &impl FailureSignal,
    bindings: &mut B,
    slot: BatchSlot,
    mut permits: P,
    remaining: u32,
    entered: &mut bool,
) -> Result<(), ExecutionError> {
    let (reaction, tag) = machine.owned_callback(slot)?;
    if machine.current_invocation_canceled() {
        machine.cancel_owned(slot, permits)?;
        return Ok(());
    }
    let outcome = if machine.direct_port_inputs {
        *entered = true;
        let mut accepted = None;
        #[cfg(feature = "diagnostics")]
        let trace = machine.callback_trace(slot, reaction, tag);
        let invocation = LogicalInvocation {
            machine,
            signal,
            reaction,
            slot,
            // A recording binding retains the leading output until the driver can observe it.
            remaining: if B::CAPTURE || B::VERIFY {
                0
            } else {
                remaining
            },
            permits: &mut permits,
            accepted: &mut accepted,
        };
        #[cfg(feature = "diagnostics")]
        trace.record("enter");
        let result = bindings.stage_with_direct_ports(invocation);
        #[cfg(feature = "diagnostics")]
        trace.record(if result.as_ref().is_ok_and(|outcome| !outcome.failed) {
            "return"
        } else {
            "failed"
        });
        let outcome = result?;
        if let Some(remaining) = accepted {
            *entered = false;
            if remaining != 0 {
                machine.finish_accepted_journal(slot, &mut (bindings, signal), remaining)?;
            }
            return Ok(());
        }
        if let Some(error) = super::invocation::callback_failure(&outcome, None) {
            signal.latch(error);
        }
        outcome
    } else {
        stage_callback(
            machine,
            signal,
            bindings,
            reaction,
            CallbackAccess {
                reaction,
                #[cfg(feature = "diagnostics")]
                slot,
                tag,
                permits: &mut permits,
            },
            None,
            entered,
        )
    };
    // A sole local port needs no queue or sequence reservation. The binding retains
    // its value until the machine spends a publication unit.
    if !outcome.failed && outcome.effect == OutputOutcome::NotReported && signal.failure().is_none()
    {
        match bindings.retain_single_port(|port| machine.preflight_local_port(reaction, port)) {
            Ok(Some(port)) => {
                machine.accept_owned_body(slot, ResultPlan::Port(port), || signal.failure())?;
                machine.finish_accepted_port(slot, port, &mut (bindings, signal), remaining)?;
                return Ok(());
            }
            Ok(None) => {}
            Err(error) => {
                signal.latch(error);
                machine.fail(signal.failure().unwrap_or(error));
            }
        }
    }
    submit_owned_result(
        machine,
        signal,
        bindings,
        slot,
        permits,
        (reaction, tag),
        outcome,
    )
}

/// Validates a general journal or records a failed callback on its issued row.
#[inline(never)]
fn submit_owned_result<P, S: SchedulerStorage, E: EffectPolicy<Permits = P>>(
    machine: &mut Machine<'_, S, E>,
    signal: &impl FailureSignal,
    bindings: &mut impl Bindings<P>,
    slot: BatchSlot,
    permits: P,
    coordinates: (ReactionIndex, Tag),
    outcome: CallbackOutcome,
) -> Result<(), ExecutionError> {
    let actual = if outcome.failed {
        ActualInvocation::Failed
    } else {
        ActualInvocation::Body
    };
    submit_result(
        machine,
        signal,
        bindings,
        coordinates,
        actual,
        (true, None),
        |machine, commands| {
            let failure = || signal.failure();
            if !outcome.failed && outcome.effect == OutputOutcome::NotReported {
                let plan = match &commands {
                    ResultCommands::Provisional(plan) => *plan,
                    ResultCommands::Borrowed([]) => Some(ResultPlan::Empty),
                    _ => None,
                };
                if let Some(plan) = plan {
                    return machine.accept_owned_body(slot, plan, failure);
                }
            }
            machine.complete_owned(slot, permits, actual, outcome.effect, commands, failure)
        },
    )
}

/// Holds a returned result while the machine checks modal obligations.
struct ModalResult {
    /// Identifies the recorded return during validation.
    key: ReportKey,
    /// Issued reaction and logical tag.
    coordinates: (ReactionIndex, Tag),
    /// Callback that ran after deadline selection.
    actual: ActualInvocation,
    /// Resumable validation of the requested mode transition.
    check: TransitionCheck,
}

impl ModalResult {
    /// Records the callback return and starts its modal checks.
    fn new<P, S: SchedulerStorage, E: EffectPolicy<Permits = P>>(
        machine: &mut Machine<'_, S, E>,
        slot: BatchSlot,
        permits: P,
        actual: ActualInvocation,
        effect: OutputOutcome,
    ) -> Result<Self, ExecutionError> {
        let ticket = machine.export_ticket(slot, permits);
        let coordinates = (ticket.reaction(), ticket.tag());
        let key = machine
            .record_return(Returned {
                invocation: ticket,
                actual,
                effect,
                error: None,
            })
            .map_err(|rejected| rejected.error)?;
        let check = machine
            .begin_modal_check(&key)?
            .ok_or_else(|| machine.failure.unwrap_or(ExecutionError::Invocation))?;
        Ok(Self {
            key,
            coordinates,
            actual,
            check,
        })
    }
}

/// The caller's next action after one nonblocking driver step.
///
/// `Continue` permits another bounded step.
/// `Pending` combines logical or physical prerequisites with the lost-wake registration result; `Terminal` returns retained local termination evidence.
#[derive(Debug)]
pub enum DriverStep {
    /// Bounded machine or callback work completed.
    Continue,
    /// The platform must retain these prerequisites and the registration result.
    Pending {
        /// Explicit prerequisites from the machine or invocation selector.
        wait: WaitSet,
        /// Atomic check-and-register result after prerequisite inspection.
        registration: WaitRegistration,
    },
    /// Local execution ended with this retained result.
    Terminal(#[doc = "Stable terminal result retained by the machine."] Terminal),
}

/// Execute one turn with the resources that the application owns.
///
/// [`Driver`] runs at most one callback. [`BatchEngine`] can dispatch a group of callbacks.
/// The effect policy supplies the permit type `P`. Applications without deferred effects use `()`.
pub trait ExecutionPolicy<C: Clock, P = ()> {
    /// Advance the machine without blocking. Register a wake request if the machine must wait.
    fn step<S: SchedulerStorage, E: EffectPolicy<Permits = P>, G: AdmissionGate, F: FailureSignal>(
        &mut self,
        machine: &mut Machine<'_, S, E>,
        gate: &mut G,
        signal: &F,
        bindings: &mut impl Bindings<P>,
    ) -> Result<DriverStep, ExecutionError>;

    /// Borrow the platform clock without a new sample.
    fn clock(&self) -> &C;

    /// Borrow the clock for input capture or deterministic time advancement.
    fn clock_mut(&mut self) -> &mut C;

    /// Update machine time before a deployment stop decision.
    fn refresh_clock<S: SchedulerStorage, E: EffectPolicy<Permits = P>>(
        &mut self,
        machine: &mut Machine<'_, S, E>,
    ) -> Result<(), ExecutionError>;
}

/// The owner of platform-side execution state for one machine loop.
///
/// It retains its clock and accepted timing samples. Across a physical wait it retains the issued identity and its permits.
/// It borrows the machine, gate, failure signal, and bindings for each step rather than owning their resources.
/// It creates no worker and performs no blocking wait.
pub struct Driver<C, P = ()> {
    /// Platform clock used for physical release and deadline selection.
    clock: C,
    /// Callback handoff retained across a physical wait.
    pending: Option<Invocation<P>>,
    /// Read-only check for the returned callback that still owns its journal.
    modal: Option<ModalResult>,
    /// Last accepted clock evidence for invocation selection.
    timing: TimingState,
    /// Clock evidence exists for the current prerequisite check.
    sampled: bool,
    /// Transition storage supplied to each machine turn.
    output: StepOutput<P>,
}

impl<C, P> Driver<C, P> {
    /// Creates a driver before any clock read or application invocation.
    pub fn new(clock: C) -> Self {
        Self {
            clock,
            pending: None,
            modal: None,
            timing: TimingState::default(),
            sampled: false,
            output: StepOutput::new(),
        }
    }
}

impl<C: Clock, P> ExecutionPolicy<C, P> for Driver<C, P> {
    /// Borrow the platform clock without changing its execution mapping.
    fn clock(&self) -> &C {
        &self.clock
    }

    /// Borrow the platform clock for deterministic time advancement.
    fn clock_mut(&mut self) -> &mut C {
        &mut self.clock
    }

    /// Refreshes callback and machine timing evidence with one sample outside admission locks.
    fn refresh_clock<S: SchedulerStorage, E: EffectPolicy<Permits = P>>(
        &mut self,
        machine: &mut Machine<'_, S, E>,
    ) -> Result<(), ExecutionError> {
        let sample = self.clock.sample()?;
        self.timing.observe(sample, machine.profile().epoch)?;
        machine.observe_clock(sample)?;
        self.sampled = true;
        Ok(())
    }

    /// Run one bounded machine turn with at most one callback.
    ///
    /// The driver checks the wake token before it evaluates prerequisites.
    /// A pending turn registers a wait after that check.
    /// A suspended invocation from another execution returns [`ExecutionError::StaleIdentity`] before either execution changes.
    /// If a turn fails, the driver cancels any unstarted ticket.
    /// The signal retains the first failure even if this turn returns a different error.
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
        if machine.batch_width() != 1 {
            return Err(ExecutionError::Invocation);
        }
        if let Some(ticket) = &self.pending {
            machine.check_pending_invocation(ticket)?;
        }
        if let Some(modal) = &self.modal {
            machine.check_returned_report(&modal.key)?;
            if !gate.matches_schedule(machine.image(), machine.profile().epoch) {
                return Err(ExecutionError::StaleIdentity);
            }
        }
        let observed = signal.token();
        let woke = signal.take_wake();
        if woke {
            self.sampled = false;
        }

        let already_failed = machine.failure.is_some();
        let mut entered = false;
        #[cfg(feature = "telemetry")]
        machine.observer.framework();
        let result = self.turn(machine, gate, signal, bindings, &mut entered);
        #[cfg(feature = "telemetry")]
        machine.observe_step(&result);
        match result {
            Ok(DriverStep::Pending { wait, .. }) => {
                self.sampled = false;
                Ok(DriverStep::Pending {
                    wait,
                    registration: signal.register(observed),
                })
            }
            Err(error) => {
                machine.fail(error);
                if signal.failure().is_none() {
                    signal.latch(machine.failure.unwrap_or(error));
                }
                if !already_failed {
                    // A binding or peer can publish its cause before this turn detects a local error.
                    machine.failure = signal.failure().or(machine.failure);
                }
                let suspended = self.modal.take().is_some();
                if suspended {
                    machine.cancel_modal_check();
                }
                if entered || suspended {
                    release_binding_commands(bindings);
                }
                if let Some(callback) = self.pending.take() {
                    machine.cancel_invocation(callback)?;
                }
                Err(error)
            }
            other => other,
        }
    }
}

impl<C: Clock, P> Driver<C, P> {
    /// Performs the operation sequence inside [`Self::step`]'s notification boundary.
    ///
    /// The turn imports failure and refreshes required clock evidence before checking the pending callback.
    /// Machine handoffs transfer callbacks, payloads, and waits to the driver.
    fn turn<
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
        entered: &mut bool,
    ) -> Result<DriverStep, ExecutionError> {
        if let Some(error) = signal.failure() {
            machine.fail(error);
        }

        if machine.profile().physical_mapping
            && !machine.skips_cleanup_clock()
            && (!self.sampled || machine.control_needs_clock())
        {
            self.refresh_clock(machine)?;
        }

        if let Some(modal) = &mut self.modal {
            if let Some(error) = machine.failure {
                return Err(error);
            }
            if machine.service_preview_stop(gate)? {
                if machine.aborting() {
                    self.modal = None;
                    machine.cancel_modal_check();
                    release_binding_commands(bindings);
                }
                return Ok(DriverStep::Continue);
            }
            if !modal.check.is_done() {
                machine.advance_modal_check(&mut modal.check);
                return Ok(DriverStep::Continue);
            }
            let modal = self.modal.take().unwrap();
            *entered = true;
            submit_result(
                machine,
                signal,
                bindings,
                modal.coordinates,
                modal.actual,
                (true, Some(&modal.check)),
                |machine, commands| {
                    let status =
                        machine.import_result(&modal.key, commands, Some(&modal.check), || {
                            signal.failure()
                        })?;
                    if status != ImportStatus::Accepted {
                        return Err(ExecutionError::Invocation);
                    }
                    Ok(())
                },
            )?;
            return Ok(DriverStep::Continue);
        }

        if let Some(callback) = &self.pending {
            if machine.invocation_tag_canceled(callback.tag()) {
                machine.cancel_invocation(self.pending.take().unwrap())?;
            }
        }
        // Verification checks every ticket at the common driver handoff.
        let prepared = if B::VERIFY {
            None
        } else {
            machine.resume_prepared(gate)
        };
        let (slot, permits, remaining) = if let Some(prepared) = prepared {
            prepared
        } else {
            let remaining = machine.advance_handoff_with_signal(
                gate,
                signal,
                &mut self.output,
                &mut (&mut *bindings, signal),
            )?;
            match self.output.take() {
                Handoff::Invoke { slot, permits } if machine.can_retain_typed_result() => {
                    (slot, permits, remaining)
                }
                Handoff::Continue if self.pending.is_none() => return Ok(DriverStep::Continue),
                handoff => return self.finish_handoff(handoff, machine, signal, bindings, entered),
            }
        };
        run_owned_body(machine, signal, bindings, slot, permits, remaining, entered)?;
        Ok(DriverStep::Continue)
    }

    /// Completes a platform handoff or resumes a callback that waited for physical release.
    #[inline(never)]
    fn finish_handoff<S: SchedulerStorage, E: EffectPolicy<Permits = P>>(
        &mut self,
        handoff: Handoff<P>,
        machine: &mut Machine<'_, S, E>,
        signal: &impl FailureSignal,
        bindings: &mut impl Bindings<P>,
        entered: &mut bool,
    ) -> Result<DriverStep, ExecutionError> {
        let boundary_settled = matches!(handoff, Handoff::Pending(_));
        let (slot, mut permits) = match handoff {
            Handoff::Publish(ticket) => {
                bindings.publish_route(ticket, machine, &mut self.clock)?;
                machine.accept_publication(ticket)?;
                return Ok(DriverStep::Continue);
            }
            Handoff::Release(payload) => {
                bindings.release(payload);
                return Ok(DriverStep::Continue);
            }
            Handoff::Invoke { slot, permits } => (slot, permits),
            Handoff::Terminal(terminal) => {
                if let Some(ticket) = self.pending.take() {
                    machine.cancel_invocation(ticket)?;
                    return Ok(DriverStep::Continue);
                }
                return Ok(DriverStep::Terminal(terminal));
            }
            Handoff::Pending(wait) if self.pending.is_none() => {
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
            Handoff::Pending(_) => {
                let ticket = self
                    .pending
                    .take()
                    .expect("callback awaiting physical release");
                (ticket.slot, ticket.permits)
            }
            // Ordinary progress never authorizes callback entry.
            Handoff::Continue => return Ok(DriverStep::Continue),
        };

        let (reaction, tag) = machine.owned_callback(slot)?;
        if machine.invocation_tag_canceled(tag) {
            machine.cancel_owned(slot, permits)?;
            return Ok(DriverStep::Continue);
        }
        let outcome = timing::invoke_at(
            reaction,
            tag,
            machine.image(),
            machine.profile(),
            &mut self.timing,
            &mut self.clock,
            |selected| {
                let external_effect =
                    machine.image().enclave().reactions()[selected].effect_contract();
                stage_callback(
                    machine,
                    signal,
                    bindings,
                    selected,
                    CallbackAccess {
                        reaction,
                        #[cfg(feature = "diagnostics")]
                        slot,
                        tag,
                        permits: &mut permits,
                    },
                    external_effect,
                    entered,
                )
            },
        );

        if let Some(sample) = self.timing.last_sample() {
            if let Err(error) = machine.observe_clock_after(sample, || signal.failure()) {
                if let Ok(InvocationResult::Completed { actual, effect }) = outcome {
                    // Keep actual device evidence. The rejected sample already prevents journal import.
                    let _ = machine.complete_owned(
                        slot,
                        permits,
                        actual,
                        effect,
                        ResultCommands::Borrowed(&mut []),
                        || signal.failure(),
                    );
                } else {
                    machine.cancel_owned(slot, permits)?;
                }
                return Err(error);
            }
        }

        match outcome {
            Ok(InvocationResult::Wait(release)) => {
                self.pending = Some(machine.export_ticket(slot, permits));
                // Dispatch precedes the bounded proof that releases downstream logical work.
                // Finish that proof before the platform sleeps on this ticket's physical release.
                if !boundary_settled {
                    return Ok(DriverStep::Continue);
                }
                Ok(DriverStep::Pending {
                    wait: WaitSet {
                        physical_release: Some(release),
                        ..WaitSet::default()
                    },
                    registration: WaitRegistration::Ready,
                })
            }
            Ok(InvocationResult::Completed { actual, effect })
                if *entered
                    && signal.failure().is_none()
                    && machine.has_modal_result(reaction, actual) =>
            {
                self.modal = Some(ModalResult::new(machine, slot, permits, actual, effect)?);
                Ok(DriverStep::Continue)
            }
            Ok(InvocationResult::Completed { actual, effect }) => submit_result(
                machine,
                signal,
                bindings,
                (reaction, tag),
                actual,
                (*entered, None),
                |machine, commands| {
                    machine.complete_owned(slot, permits, actual, effect, commands, || {
                        signal.failure()
                    })
                },
            )
            .map(|()| DriverStep::Continue),
            Err(error) => {
                machine.cancel_owned(slot, permits)?;
                Err(error)
            }
        }
    }
}
