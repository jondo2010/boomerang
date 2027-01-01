//! The machine owns the scheduler state for one Enclave.
//!
//! The driver calls [`Machine::advance`] with a work quota. Each step consumes part of that quota.
//! The machine retains unfinished work until the next turn. It issues tickets in reaction order.
//! Each ticket reserves a reactor until the machine accounts for its commands and permits.
//!
//! The driver handles each [`Transition`] outside the admission gate.
//!
//! - `Dispatch` hands the driver a ticket. Run the callback outside the machine and return the actual outcome.
//! - `Release` transfers a payload handle. Release its value exactly once.
//! - `Pending` lists prerequisites. Register a wake and check them again before waiting.
//! - `Continue` requests another turn. Control work can yield before the quota runs out.
//! - `Terminal` reports the local termination result.
//!
//! Shared gates protect input revisions and progress announcements.
//! A worker without routes can reuse a checked revision while it owns an empty gate.
//! Event delivery, callback execution, command publication and cleanup run outside the gate.
//!
//! The machine applies journals in ticket order. A command can publish a port, schedule an action,
//! request a mode change or request shutdown. The scheduler dispatches any resulting reactions in later steps.
//! Each private submodule implements one part of this process. All steps use the same state.

use super::{
    admission::AdmissionGate,
    lifecycle::{
        DriverRelease, IdlePolicy, Lifecycle, LifecycleState, ShutdownEntries, ShutdownStage,
        StopRequest,
    },
    modes::{ModalStep, ModalWork},
    progress::{Completion, CompletionScope, ProgressFacts},
    work::{Event, EventTarget, ReactorState},
};
use crate::sched::routes::RoutePublication;
use crate::{
    error::{ExecutionError, SetupError},
    execution::{
        invocation::{
            ActualInvocation, Command, CommandEffect, ImportStatus, Invocation, InvocationReport,
            Rejected, ReportKey, ResultCommands, Returned,
        },
        setup::Prepared,
    },
    sched::effects::{
        DeferredOutcome, DirectOutcome, EffectPolicy, EffectReservation, EffectStep, EffectSummary,
        EffectUpdate, OutputOutcome,
    },
    storage::{
        scheduler::{CommandJournal, EventQueue, SchedulerStorage},
        AdmissionSlot, BatchSlot, CurrentPortDestination, CurrentPortPublished, PayloadHandle,
    },
    time::{ClockSample, Tag},
};
use boomerang_runtime_types::image::{
    ActionIndex, ActionTiming, DeadlineMissImage, LevelReactionImage, LifecycleReactionImage,
    LocalScheduleView, PortIndex, ReactionIndex, ReactorIndex, RouteIndex, ScopeIndex,
    StartDeadlineImage, TimingDomain,
};
use core::time::Duration;
use tinymap::Keys;

mod batch;
#[cfg(feature = "diagnostics")]
mod diagnostics;

pub use batch::InvocationSlot;
use batch::ResultCapacity;
pub(crate) use batch::ResultPlan;
use batch::{Batch, State};
mod boundary;
mod coordination;
mod effects;
mod lifecycle;
mod publication;
mod routes;
mod scheduling;
mod selection;
mod shutdown;
use boundary::Boundary;
use selection::Selection;

#[cfg(test)]
mod test;

/// Prerequisites returned when local accounting cannot currently make useful progress.
///
/// The driver combines machine prerequisites with any retained ticket's physical release threshold.
/// Callers recheck these facts under their wake-registration protocol instead of treating a pending result as terminal completion.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct WaitSet {
    /// Compiler-projected inbound route evidence remains incomplete.
    pub routes: bool,
    /// Fresh local input can provide work.
    pub input: bool,
    /// A selected physical instant must arrive.
    pub physical_release: Option<ClockSample>,
    /// An independently released resource is required.
    pub capacity: bool,
    /// The actual invocation report has not returned.
    pub active_invocation: bool,
    /// Submitted external operations remain unresolved.
    pub effects: bool,
    /// Authorized lifecycle work remains outstanding.
    pub lifecycle: bool,
}

/// The machine's retained local termination classification.
///
/// Graceful and idle results follow their declared drain contracts.
/// Abort or failure does not imply physical rollback, and failure can remain visible while an issued invocation still owes its actual outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Terminal {
    /// Graceful shutdown work completed.
    Graceful,
    /// Stable idle termination completed.
    Idle,
    /// An authorized abort canceled execution.
    Aborted,
    /// The first failure cause.
    Failed(#[doc = "First retained execution failure."] ExecutionError),
}

/// The ownership or control handoff returned by a machine turn.
///
/// The binding acts on this value after mutable machine access and admission-gate closures have ended.
/// Dispatch and release transfer owned obligations; other variants identify another turn, explicit prerequisites, or retained termination evidence.
#[derive(Debug)]
pub enum Transition<P = ()> {
    /// Publish one route obligation outside every admission gate.
    Publish(
        #[doc = "Source ticket retained until destination acceptance."]
        super::routes::RoutePublication,
    ),
    /// Invoke application code outside machine mutation.
    Dispatch(#[doc = "Owned ticket for the single accountable invocation."] Invocation<P>),
    /// Release this payload outside machine mutation.
    Release(#[doc = "Owned payload that the binding must release exactly once."] PayloadHandle),
    /// Register these explicit prerequisites.
    Pending(#[doc = "Explicit prerequisites for the next machine turn."] WaitSet),
    /// Call `advance` again for another bounded internal accounting turn.
    Continue,
    /// Local execution has a terminal result.
    Terminal(#[doc = "Stable graceful, idle, abort, or failure result."] Terminal),
}

/// Machine handoff before a driver selects its callback return protocol.
pub(crate) enum Handoff<P> {
    /// The row is issued and retains the callback identity.
    Invoke {
        /// Batch row that owns the invocation.
        slot: BatchSlot,
        /// Effect permissions reserved for this callback.
        permits: P,
    },
    /// The driver publishes the retained route ticket.
    Publish(super::routes::RoutePublication),
    /// The binding owns this payload release.
    Release(PayloadHandle),
    /// The driver registers the settled prerequisites.
    Pending(WaitSet),
    /// The machine needs another bounded turn.
    Continue,
    /// The machine reached a terminal result.
    Terminal(Terminal),
}

/// Caller-owned output shared by internal work steps during one machine turn.
///
/// A step reports a handoff only when this slot contains a transition.
/// Ordinary progress leaves the slot empty and avoids transporting a transition payload.
pub(crate) struct StepOutput<P>(Option<Handoff<P>>);

impl<P> StepOutput<P> {
    /// Creates an empty transition slot before a driver enters the machine.
    pub(crate) fn new() -> Self {
        Self(None)
    }

    /// Stores a transition and marks the step ready for handoff processing.
    fn emit(&mut self, transition: Handoff<P>) -> bool {
        debug_assert!(self.0.is_none());
        self.0 = Some(transition);
        true
    }

    /// Adapts a cold helper's optional transition to the internal progress signal.
    fn store(&mut self, transition: Option<Handoff<P>>) -> bool {
        match transition {
            Some(transition) => self.emit(transition),
            None => false,
        }
    }

    /// Transfers the output after a step reports that it produced a transition.
    pub(crate) fn take(&mut self) -> Handoff<P> {
        self.0.take().expect("step output is present")
    }
}

/// Accepted local execution evidence. Port handles remain valid until the next scheduler unit.
#[derive(Clone, Copy)]
pub enum Accepted {
    /// A committed transition and its effective tag.
    Mode(boomerang_runtime_types::image::ModeIndex, Tag),
    /// One publication or delayed destination installation.
    Port(PortIndex, Tag),
    /// An application stop command and its invocation tag.
    Stop(StopRequest, Tag),
    /// The verification limit forced shutdown before the application authorized it.
    Guard,
    /// Final classification and effective stop boundary.
    End(Terminal, Option<Tag>),
}

/// A verification point in a closed logical execution.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Verification {
    /// Inspect the decision from the preceding accepted port or stop command.
    Accepted,
    /// Check the silent interval strictly before this proposed tag. Proposals can repeat.
    BeforeAdvance(#[doc = "Proposed tag."] Tag),
    /// Check statically ordered predecessors before the driver receives a ticket.
    BeforeDispatch(
        #[doc = "Selected reaction."] ReactionIndex,
        #[doc = "Invocation tag."] Tag,
    ),
    /// All work and current values at this tag have drained.
    Complete(#[doc = "Completed tag."] Tag),
    /// No more work lies inside the verification interval. Check the remaining silence.
    Limit,
}

/// Exclusive access to the accepted callback's remaining binding slots.
pub(crate) trait RetainedResults<P> {
    /// Specialize the active binding before any scheduler work.
    const CAPTURE: bool = false;
    /// Enable verification points for a closed logical run.
    const VERIFY: bool = false;
    /// Restore an external replay cutoff even when a graceful request arrives earlier.
    const EXTERNAL_CUTOFF: bool = false;
    /// Bound verification independently of application shutdown and the legacy guard.
    fn verification_limit(&self) -> core::ops::Bound<Tag> {
        core::ops::Bound::Unbounded
    }
    /// Return a break to cancel unstarted work without an execution failure.
    fn verify(&mut self, _: Verification) -> Result<core::ops::ControlFlow<()>, ExecutionError> {
        Ok(core::ops::ControlFlow::Continue(()))
    }

    /// Upper bound for logical verification.
    fn guard(&self) -> Option<Tag> {
        None
    }

    /// Observe an occurrence before the next installation can replace its payload.
    fn accepted<S: SchedulerStorage, E: EffectPolicy<Permits = P>>(
        &mut self,
        _: Accepted,
        _: &Machine<'_, S, E>,
    ) -> Result<(), ExecutionError> {
        Ok(())
    }

    /// Releases a detached direct port value at the end of its charged cleanup unit.
    /// Raw transition callers retain the external handoff.
    fn release_current(
        &mut self,
        value: PayloadHandle,
    ) -> Result<Option<ExecutionError>, PayloadHandle> {
        Err(value)
    }

    /// Attempts direct port publication and returns `None` for the command path.
    fn publish_port(
        &mut self,
        _destination: CurrentPortDestination<'_>,
        _remaining: usize,
    ) -> Result<Option<CurrentPortPublished>, ExecutionError> {
        Ok(None)
    }

    /// Reports any failure that occurred during payload release.
    fn failure_after_release(&self) -> Option<ExecutionError> {
        None
    }
    /// Takes the next retained command for publication.
    fn publish(&mut self, _: usize) -> Result<Command, ExecutionError> {
        Err(ExecutionError::Invocation)
    }
    /// Releases the next retained command without publication.
    fn discard(&mut self, _: usize) -> Result<(), ExecutionError> {
        Err(ExecutionError::Invocation)
    }
}

// Raw machine callers supply materialized commands.
impl<P> RetainedResults<P> for () {}

/// Disposition of a work unit after lifecycle and boundary checks.
enum ControlUnit {
    /// Ordinary scheduler work can use this unit.
    Work,
    /// Control processing consumed the unit.
    Charged,
    /// The driver must handle the emitted result.
    Handoff,
}

/// Compact canonical work result; transition payloads remain in `StepOutput`.
enum WorkResult {
    /// The machine continues within its current turn.
    Progress,
    /// The output requires ordinary boundary handoff processing.
    Ready,
    /// Tag cleanup returned a value and retains the ordinary work continuation.
    CleanupRelease,
}

impl WorkResult {
    /// Reports whether the work unit wrote a handoff.
    fn from_ready(ready: bool) -> Self {
        if ready {
            Self::Ready
        } else {
            Self::Progress
        }
    }
}

/// Compact result for internal work that neither dispatches nor releases ownership.
enum WorkStep {
    /// The selection unit found an eligible reaction.
    Selected(ReactionIndex),
    /// One bounded operation completed or changed the retained phase.
    Progress,
    /// No event supplies a current logical tag.
    Idle,
}
/// The canonical work program resumed by the machine's work-unit helper.
///
/// Its arguments retain the next table row, trigger relationship, selection candidate, or prepared invocation.
/// Changing this phase does not execute a callback; only a dispatch transition gives the binding an invocation ticket.
#[derive(Clone, Copy)]
enum Phase<'i> {
    /// Check one inbound endpoint before considering a ready reaction.
    CheckRoute {
        /// Candidate that requires inbound progress evidence.
        reaction: ReactionIndex,
        /// Remaining route endpoints to inspect.
        routes: Keys<RouteIndex>,
        /// Remaining reaction candidates after this check.
        keys: Keys<ReactionIndex>,
        /// Whether all candidates share a dependency level and priority.
        uniform: bool,
        /// Highest-ranked eligible reaction found so far.
        best: Option<ReactionIndex>,
    },
    /// Inspect one outbound fan-out endpoint before local propagation.
    Publish(PortIndex, Keys<RouteIndex>),
    /// Insert one startup action from the selected startup table.
    Startup(
        #[doc = "Select the timer table when true, or the ordinary startup table when false."] bool,
        #[doc = "Next entry index within the selected startup table."] usize,
    ),
    /// Apply reported commands or select the next logical event.
    Work,
    /// Schedule a periodic successor from the prior timer tag.
    Recur(
        #[doc = "Periodic action whose successor requires insertion."] ActionIndex,
        #[doc = "Prior executable timer tag used as the recurrence origin."] Tag,
    ),
    /// Activate one compiled reaction trigger.
    Propagate(
        #[doc = "Action source retained for progress accounting."] Option<ActionIndex>,
        #[doc = "Remaining validated trigger rows."] &'i [LevelReactionImage],
    ),
    /// Inspect one reaction for dependency and priority selection.
    Select(
        #[doc = "Remaining reaction candidates; exhaustion completes selection."]
        Keys<ReactionIndex>,
        #[doc = "All ready rows share one dependency level and priority."] bool,
        #[doc = "Best eligible reaction selected from the preceding rows."] Option<ReactionIndex>,
    ),
    /// Reserve declared operation permits before ticket dispatch.
    Prepare,
    /// Release one action value after current-tag work completes.
    CleanActions(#[doc = "Remaining current-tag action values."] Keys<ActionIndex>),
    /// Release one port value after current-tag work completes.
    CleanPorts(#[doc = "Remaining current-tag port values."] Keys<PortIndex>),
}
/// Read-only callback inputs. Payload ownership stays with the machine.
#[derive(Clone, Copy)]
pub struct CallbackInputs<'a> {
    /// Action payloads and their delivery tags.
    actions: tinymap::TinyMapRef<'a, ActionIndex, super::work::ActionState>,
    /// Current port payloads.
    ports: tinymap::TinyMapRef<'a, PortIndex, super::work::PortState>,
}

impl<'a> CallbackInputs<'a> {
    /// Borrows current-tag action values for the payload binding.
    pub fn action_present(&self, action: ActionIndex, tag: Tag) -> bool {
        self.actions
            .get(action)
            .is_some_and(|state| state.present_at == Some(tag))
    }
    /// Borrow the current concrete payload identity for a standard action.
    pub fn action_value(&self, action: ActionIndex) -> Option<&'a PayloadHandle> {
        self.actions.get(action).and_then(|s| s.value.as_ref())
    }
    /// Borrows a current-tag port value for the payload binding.
    pub fn port_value(&self, port: PortIndex) -> Option<&'a PayloadHandle> {
        self.ports.get(port).and_then(|s| s.value.as_ref())
    }
}

/// The canonical owner of one Enclave's scheduler resources and continuation state.
///
/// The checked image supplies topology and policy, `S` supplies concrete state storage, and `E` selects effect accounting.
/// [`Self::advance`] returns ownership handoffs instead of invoking application code under mutation.
/// An integrator pairs this machine with a matching admission gate and returns each issued ticket through completion or cancellation.
pub struct Machine<'i, S: SchedulerStorage, E: EffectPolicy> {
    /// Platform sink for this execution.
    pub(crate) diagnostics: crate::diagnostics::Diagnostics,
    /// A serialized work unit can select one dispatch, delivery or route ticket.
    #[cfg(feature = "diagnostics")]
    diagnostic_gate: diagnostics::Reporting,
    /// Last reported prerequisite set.
    #[cfg(feature = "diagnostics")]
    pub(crate) diagnostic_wait: Option<(WaitSet, crate::execution::failure::WaitRegistration)>,
    /// A terminal result can be polled repeatedly.
    #[cfg(feature = "diagnostics")]
    pub(crate) diagnostic_done: bool,
    /// Optional scheduler accounting.
    pub(crate) observer: crate::telemetry::Observer,
    /// Admission, proof, and publication protocol retained across bounded turns.
    boundary: Boundary,
    /// Validated descriptor, local policy, and execution profile.
    pub(crate) prepared: Prepared<'i>,
    /// Concrete bounded canonical work and state storage.
    pub(crate) storage: S,
    /// Selected direct-only or bounded deferred-effect accounting policy.
    pub(crate) effects: E,
    /// Next bounded application-work operation.
    phase: Phase<'i>,
    /// Ready reaction bounds and route-blocking evidence for the current selection pass.
    selection: Selection,
    /// Conservative typed key bounds for current-tag action payloads.
    action_cleanup: Option<(ActionIndex, ActionIndex)>,
    /// Logical tag whose events and reactions are currently processed.
    pub(crate) current: Option<Tag>,
    /// Whether the current tag reaches the installed stop boundary.
    current_reaches_stop: bool,
    /// The machine has recorded a callback at its current tag.
    executed_current: bool,
    /// Counts and dispatch-order cursors for the invocation rows in scheduler storage.
    batch: Batch,
    /// The binding pool stays exclusive between result acceptance and publication.
    retained_result_supported: bool,
    /// At least one scope declares a shutdown input outside the global table.
    has_scoped_shutdown: bool,
    /// The paired binding started empty and every installed port uses its typed current-tag slot.
    pub(crate) direct_port_inputs: bool,
    /// Last issued event or invocation sequence.
    sequence: u64,
    /// First retained terminal execution failure.
    pub(crate) failure: Option<ExecutionError>,
    /// Number of callbacks that actually ran.
    executed: u64,
    /// Logical tag of the most recent actual callback.
    pub(crate) last_executed: Option<Tag>,
    /// Owned payload awaiting release outside machine mutation.
    release: Option<PayloadHandle>,
    /// Bounded modal cursor, including any temporarily removed event.
    modal: Option<ModalWork>,
    /// Checked revision that identifies the current modal transition.
    modal_revision: u64,
    /// Reserved stop control and bounded shutdown state.
    lifecycle: Lifecycle<'i>,
    /// Most recent accepted sample for native admission exclusion.
    sample: Option<ClockSample>,
}
impl<'i, S: SchedulerStorage, E: EffectPolicy> Machine<'i, S, E> {
    /// Checks and consumes prepared declarations, concrete storage, and the selected effect policy.
    ///
    /// State domains must match the image, bounded resources must have sufficient capacity, and owned event, command, and payload state must start empty.
    /// Construction creates scheduler continuation state without invoking application initialization or reaction callbacks.
    /// The integrator retains the separate matching admission gate and payload binding.
    pub fn new(prepared: Prepared<'i>, mut storage: S, effects: E) -> Result<Self, SetupError<'i>> {
        prepared.check_storage(storage.shape())?;
        effects.validate(
            prepared.image().local().capacities,
            prepared.profile().epoch,
        )?;
        if prepared.image().local().capacities.deferred_operations > 0
            && !effects.supports_deferred()
        {
            return Err(SetupError::Unsupported {
                capability: "deferred effects",
            });
        }
        let parts = storage.parts();
        if parts.reactors.len() != prepared.image().enclave().reactors().len()
            || parts.actions.len() != prepared.image().enclave().actions().len()
            || parts.modes.len() != prepared.image().enclave().modes().len()
            || parts.scopes.len() != prepared.image().enclave().scopes().len()
            || parts.reactions.len() != prepared.image().enclave().reactions().len()
            || parts.events.capacity() < prepared.image().local().capacities.events as usize
            || parts.commands.capacity()
                < prepared.image().local().capacities.commands_per_invocation as usize
            || parts
                .actions
                .values()
                .any(|s| s.value.is_some() || s.present_at.is_some())
            || parts.ports.values().any(|s| s.value.is_some())
            || parts.ports.len() != prepared.image().enclave().ports().len()
            || parts.invocations.len()
                != prepared.image().local().capacities.active_invocations as usize
            || (S::SINGLE_LANE && parts.invocations.len() != 1)
            || parts.invocations.values().any(|row| !row.is_empty())
            || parts.reactors.values().any(|row| row.invocation.is_some())
            || !parts.events.is_empty()
            || !parts.commands.is_empty()
        {
            return Err(SetupError::Capacity {
                resource: "initial storage",
            });
        }
        let batch = Batch::new(parts.invocations.keys());
        if S::RANKED_READY
            && (!prepared.image().enclave().routes().is_empty()
                || !prepared.image().enclave().modes().is_empty()
                || prepared.image().local().capacities.active_invocations != 1)
        {
            return Err(SetupError::Unsupported {
                capability: "ranked readiness outside route-free, mode-free sequential execution",
            });
        }
        if S::RANKED_READY && !storage.ranked_ready_matches(prepared.image()) {
            return Err(SetupError::ReadinessOrder);
        }
        let image = prepared.image().enclave();
        let has_scoped_shutdown = image.scopes().keys().any(|scope| {
            image
                .scope_shutdown_reactions(scope)
                .iter()
                .any(|entry| !Self::global_shutdown_contains(image.shutdown_reactions(), *entry))
        });
        let modal = ModalWork::initial(prepared.image());
        let release_required = prepared
            .image()
            .enclave()
            .reactions()
            .values()
            .any(|r| r.external_effect());
        let mut selection = Selection::default();
        for reaction in prepared.image().enclave().reactions().keys() {
            if storage.parts().reactions[reaction].ready {
                if S::RANKED_READY {
                    storage.insert_ranked_ready(reaction);
                } else {
                    selection.insert(reaction, prepared.image());
                }
            }
        }
        Ok(Self {
            diagnostics: Default::default(),
            #[cfg(feature = "diagnostics")]
            diagnostic_gate: Default::default(),
            #[cfg(feature = "diagnostics")]
            diagnostic_wait: None,
            #[cfg(feature = "diagnostics")]
            diagnostic_done: false,
            observer: Default::default(),
            boundary: Boundary::new(),
            lifecycle: Lifecycle::new(release_required),
            prepared,
            storage,
            effects,
            phase: Phase::Startup(false, 0),
            selection,
            action_cleanup: None,
            current: None,
            current_reaches_stop: false,
            executed_current: false,
            batch,
            retained_result_supported: false,
            has_scoped_shutdown,
            direct_port_inputs: false,
            sequence: 0,
            failure: None,
            executed: 0,
            last_executed: None,
            release: None,
            modal: Some(modal),
            modal_revision: 0,
            sample: None,
        })
    }

    /// Selects idle policy before the first machine transition.
    pub fn set_idle_policy(&mut self, policy: IdlePolicy) -> Result<(), ExecutionError> {
        if self.lifecycle.state != LifecycleState::Ready {
            return Err(ExecutionError::Invocation);
        }
        self.lifecycle.idle = policy;
        Ok(())
    }

    /// Keep native time interruptible while local producers own sender handles.
    pub fn register_producers(&mut self) -> Result<(), ExecutionError> {
        self.set_idle_policy(IdlePolicy::KeepAlive)?;
        self.lifecycle.producers = true;
        Ok(())
    }

    /// Resume automatic idle termination after the last external producer retires.
    /// Existing reservations and accepted work still prevent idle completion.
    pub fn retire_producers(&mut self) {
        self.lifecycle.producers = false;
        self.lifecycle.idle = IdlePolicy::StopWhenIdle;
    }

    /// Reads the canonical lifecycle state.
    pub fn lifecycle(&self) -> LifecycleState {
        self.lifecycle.state
    }

    /// Set a local application timeout relative to startup. Shutdown observes the
    /// same tag after all ordinary callbacks there have retired.
    pub fn set_application_timeout(&mut self, duration: Duration) -> Result<(), ExecutionError> {
        if !matches!(self.phase, Phase::Startup(..))
            || self.lifecycle.delegated
            || self.lifecycle.stop.is_some()
            || self.lifecycle.pending.is_some()
        {
            return Err(ExecutionError::Invocation);
        }
        self.lifecycle.stop = Some(Tag::new(duration, 0));
        self.lifecycle.inclusive = true;
        Ok(())
    }

    /// Retains a stop request even when ordinary payload, event, or admission resources are full.
    ///
    /// Abort takes precedence; repeated graceful requests retain the earlier delay.
    /// A later control unit assigns the effective stop tag against execution and published bounds, so this call does not synchronously drain work.
    pub fn request_stop(&mut self, request: StopRequest) -> Result<(), ExecutionError> {
        if matches!(
            self.lifecycle.state,
            LifecycleState::Stopped | LifecycleState::Failed
        ) {
            return Err(self.failure.unwrap_or(ExecutionError::Invocation));
        }
        // Once abort takes effect, further stop requests cannot restart cleanup.
        if self.lifecycle.abort {
            return Ok(());
        }
        #[cfg(feature = "diagnostics")]
        self.record(crate::diagnostics::Event::Lifecycle(match request {
            StopRequest::Graceful { .. } => "stop_requested",
            StopRequest::Abort => "abort_requested",
        }));
        self.lifecycle.pending = Some(
            self.lifecycle
                .pending
                .map_or(request, |pending| pending.merge(request)),
        );
        self.lifecycle.assign = None;
        self.boundary.restart_ingress();
        Ok(())
    }

    /// Latches failure without discarding active work or known physical outcomes.
    pub fn fail(&mut self, error: ExecutionError) {
        self.failure.get_or_insert(error);
        self.lifecycle.state = LifecycleState::Failed;
    }

    /// Imports and publishes the platform's first-cause failure through the same owner.
    pub fn advance_with_signal<G: AdmissionGate, F: crate::execution::failure::FailureSignal>(
        &mut self,
        gate: &mut G,
        signal: &F,
    ) -> Result<Transition<E::Permits>, ExecutionError> {
        let mut output = StepOutput::new();
        self.advance_handoff_with_signal(gate, signal, &mut output, &mut ())?;
        Ok(self.checked_transition(output.take()))
    }

    /// Reports whether a dispatched callback was canceled before it started.
    pub fn invocation_canceled(&self, invocation: &Invocation<E::Permits>) -> bool {
        self.invocation_tag_canceled(invocation.tag())
    }

    /// Reports whether shutdown waits for the binding's release contract.
    pub fn needs_driver_release(&self) -> bool {
        matches!(self.lifecycle.stage, ShutdownStage::Wait)
            && !self.lifecycle.driver_released
            && !self.lifecycle.abort
            && self.failure.is_none()
    }

    /// Applies an actual driver-release result outside device callbacks.
    pub fn driver_release(&mut self, outcome: DriverRelease) -> Result<(), ExecutionError> {
        match outcome {
            DriverRelease::Complete => self.lifecycle.driver_released = true,
            DriverRelease::Pending => {}
            DriverRelease::Failed => {
                self.fail(ExecutionError::Effect);
                return Err(ExecutionError::Effect);
            }
        }
        Ok(())
    }

    /// Returns the retained source obligation without changing its accounting.
    pub fn pending_publication(&self) -> Option<RoutePublication> {
        self.boundary.publication()
    }

    /// Retires the source ticket only after the adapter establishes destination accounting.
    pub fn accept_publication(&mut self, ticket: RoutePublication) -> Result<(), ExecutionError> {
        self.boundary
            .accept_publication(ticket, self.profile().epoch)
    }

    /// Returns source progress evidence required by a later common-stop assignment.
    pub fn route_source_floor(&self) -> Option<Tag> {
        self.boundary.source_floor()
    }

    /// Reads this reactor's folded summary together with terminal evidence still held by the selected effect policy.
    ///
    /// The projection exposes known commitments before another owner turn without double counting folded records.
    /// It does not establish computational finality or expand the reactor's direct-effect boundary.
    pub fn direct_effects(&self, reactor: ReactorIndex) -> Result<EffectSummary, ExecutionError> {
        let rows = self.storage.reactor_values();
        let row = rows.get(reactor).ok_or(ExecutionError::StaleIdentity)?;
        let pending = self.effects.unfolded_summary(reactor);
        Ok(EffectSummary {
            commitments: row
                .commitments
                .checked_add(pending.commitments)
                .ok_or(ExecutionError::Effect)?,
            failed: row.effect_failed || pending.failed,
            unknown: row.effect_unknown || pending.unknown,
        })
    }

    /// Returns the selected effect policy without introducing optional state.
    pub fn effect_policy(&self) -> &E {
        &self.effects
    }

    /// Sets the maximum number of outstanding reaction invocations in this Enclave.
    ///
    /// `width` must fit the compiled active-invocation bound and the validated scheduler backing.
    /// Independent ready reactions determine the actual batch size, up to this limit.
    /// A live batch prevents policy changes until every invocation retires. Existing sequential drivers select one.
    pub fn set_batch_width(&mut self, width: u32) -> Result<(), ExecutionError> {
        if width == 0 || width > self.image().local().capacities.active_invocations {
            return Err(ExecutionError::Capacity {
                resource: "active invocations",
            });
        }
        if self.active_invocations() != 0 {
            return Err(ExecutionError::Invocation);
        }
        self.batch.width = width as usize;
        Ok(())
    }

    /// Returns the selected maximum number of outstanding tickets.
    pub fn batch_width(&self) -> usize {
        self.batch.width
    }

    /// Ends selection for the current batch so the driver can execute its retained tickets.
    ///
    /// This permits a batch smaller than the selected width when no further reaction is currently eligible.
    /// Unselected ready reactions remain available for the next batch.
    pub fn seal_batch(&mut self) {
        if self.active_invocations() > 0 {
            self.finish_filling();
        }
    }

    /// Counts invocations that still reserve scheduler slots in this batch.
    ///
    /// This includes unstarted tickets, executing callbacks, and returned callbacks with unfinished command or permit processing.
    pub fn active_invocations(&self) -> usize {
        if S::SINGLE_LANE {
            usize::from(self.first_lane().is_some())
        } else {
            self.batch.active
        }
    }

    /// Resolves a live ticket to its body or to its authorized deadline handler.
    ///
    /// The driver supplies the callback selected by its timing policy.
    /// This check does not start the callback or release the ticket.
    pub fn binding_callback(
        &self,
        invocation: &Invocation<E::Permits>,
        actual: ActualInvocation,
    ) -> Result<ReactionIndex, ExecutionError> {
        let active = self.validate_ticket(invocation)?;
        if self.invocation_canceled(invocation)
            || !matches!(
                actual,
                ActualInvocation::Body | ActualInvocation::Handler(_)
            )
        {
            return Err(ExecutionError::Invocation);
        }
        self.reported_reaction(active.reaction, actual)
    }

    /// Records a callback outcome and imports its commands for a width-one driver.
    ///
    /// `invocation` is the issued ticket. `report` supplies the actual callback outcome, device result, and borrowed command slots.
    /// Batch callers use [`Self::record_return`] and [`Self::import_report`] separately because command import can wait for other invocations.
    /// This convenience method treats that wait as an invocation failure.
    ///
    /// The machine records the actual outcome before it validates commands.
    /// Rejected commands remain caller-owned. Accepted commands require later machine turns before the invocation retires.
    pub fn complete(
        &mut self,
        invocation: Invocation<E::Permits>,
        report: InvocationReport<'_>,
    ) -> Result<(), ExecutionError> {
        let key = self
            .record_return(Returned {
                invocation,
                actual: report.actual,
                effect: report.effect,
                error: None,
            })
            .map_err(|rejected| rejected.error)?;
        let status = self.import_result(
            &key,
            ResultCommands::Borrowed(report.commands),
            None,
            || None,
        )?;
        self.finish_sequential_import(status)
    }

    /// Returns an issued ticket without executing its callback.
    ///
    /// `invocation` must identify an outstanding ticket whose callback has not started.
    /// The driver uses this when stop or failure cancels a ticket held for physical release.
    /// Cancellation returns its deferred permits and supplies no logical commands.
    /// The slot and reactor remain reserved until later machine turns finish permit processing.
    pub fn cancel_invocation(
        &mut self,
        invocation: Invocation<E::Permits>,
    ) -> Result<(), ExecutionError> {
        let key = self
            .record_return(Returned {
                invocation,
                actual: ActualInvocation::Skipped,
                effect: OutputOutcome::NotReported,
                error: None,
            })
            .map_err(|rejected| rejected.error)?;
        self.apply_cancellation(key.slot);
        Ok(())
    }

    /// Records one invocation's actual outcome before command import waits for the other callbacks.
    ///
    /// `returned` owns the issued ticket and its deferred permits.
    /// It also supplies the actual body, handler, skip, or failure classification and any known direct device outcome.
    /// Its optional error supplies a failure from the callback adapter.
    ///
    /// Identity rejection returns the unchanged value through [`Rejected`] without releasing its slot or reactor.
    /// Acceptance returns a [`ReportKey`] for later command import, even if the reported outcome causes execution failure.
    /// Direct device evidence immediately enters the owning reactor's summary.
    /// A later journal rejection cannot discard that evidence.
    #[allow(
        clippy::result_large_err,
        reason = "Identity rejection returns owned permits without allocation"
    )]
    #[inline(always)]
    pub fn record_return(
        &mut self,
        returned: Returned<E::Permits>,
    ) -> Result<ReportKey, Rejected<Returned<E::Permits>>> {
        let active = match self.validate_ticket(&returned.invocation) {
            Ok(active) => active,
            Err(error) => {
                return Err(Rejected {
                    error,
                    item: returned,
                })
            }
        };
        let Returned {
            invocation,
            actual,
            effect,
            error,
        } = returned;
        let key = ReportKey {
            origin: invocation.origin,
            epoch: invocation.epoch,
            sequence: invocation.sequence,
            slot: invocation.slot,
            generation: invocation.generation,
        };
        self.record_outcome(
            invocation.slot,
            active,
            actual,
            effect,
            error,
            invocation.permits,
        );
        Ok(key)
    }

    /// Accepts one returned invocation's command journal in dispatch order.
    ///
    /// `key` identifies an outcome accepted by [`Self::record_return`].
    /// `commands` borrows that invocation's fixed journal slots, including empty slots.
    /// Its total length must fit the compiled per-invocation command bound.
    ///
    /// Import waits until every issued ticket returns and all earlier journals finish machine-side processing.
    /// [`ImportStatus::Waiting`] leaves the complete journal caller-owned for a later retry.
    /// Acceptance validates the whole journal before moving its commands into the machine's existing command queue.
    /// The slot remains active while the machine applies accepted commands and processes returned permits.
    /// Errors leave unimported commands and their payload-release obligations with the binding.
    pub fn import_report(
        &mut self,
        key: &ReportKey,
        commands: &mut [Option<Command>],
    ) -> Result<ImportStatus, ExecutionError> {
        self.import_result(key, ResultCommands::Borrowed(commands), None, || None)
    }

    /// Returns the actual invocation count. Proof-only intervals do not change it.
    pub fn executed_invocations(&self) -> u64 {
        self.executed
    }

    /// Indicates whether one ingress transfer can use the canonical release slot.
    pub(crate) fn can_transfer_ingress(&self) -> bool {
        self.release.is_none()
    }

    /// Tests whether established lifecycle control cancels this accepted input.
    pub(crate) fn discards_ingress(&self, tag: Tag) -> bool {
        self.failure.is_some()
            || self.lifecycle.abort
            || self.lifecycle.excludes(tag)
            || (self.lifecycle.delegated
                && matches!(
                    self.lifecycle.stage,
                    ShutdownStage::Wait
                        | ShutdownStage::Finality(_)
                        | ShutdownStage::RouteFinality(_)
                        | ShutdownStage::RouteSettlement(_)
                        | ShutdownStage::Done
                ))
    }

    /// Returns the last actual invocation tag.
    pub fn last_executed_tag(&self) -> Option<Tag> {
        self.last_executed
    }
    /// Borrow only the input tables so parallel callbacks need no access to the scheduler.
    #[inline]
    pub fn callback_inputs(&self) -> CallbackInputs<'_> {
        CallbackInputs {
            actions: self.storage.action_values(),
            ports: self.storage.port_values(),
        }
    }

    /// Check whether the action fired at this tag.
    pub fn action_present(&self, action: ActionIndex, tag: Tag) -> bool {
        self.callback_inputs().action_present(action, tag)
    }
    /// Borrow the payload identity for a standard action.
    pub fn action_value(&self, action: ActionIndex) -> Option<&PayloadHandle> {
        self.callback_inputs().action_value(action)
    }
    /// Borrow the current port payload identity.
    pub fn port_value(&self, port: PortIndex) -> Option<&PayloadHandle> {
        self.callback_inputs().port_value(port)
    }
    /// Capture an immutable identity for native input and worker events.
    #[inline]
    pub(crate) fn diagnostic_scope(&self) -> crate::diagnostics::Scope<'i> {
        self.diagnostics.scope(
            self.image().enclave().enclave_id().as_str(),
            self.profile().epoch,
        )
    }

    /// Copy the dispatch identity before a worker takes the ticket.
    #[inline]
    pub fn trace_ticket(
        &self,
        ticket: &Invocation<E::Permits>,
    ) -> crate::diagnostics::Callback<'i> {
        #[cfg(not(feature = "diagnostics"))]
        let _ = ticket;
        crate::diagnostics::Callback {
            scope: self.diagnostic_scope(),
            #[cfg(feature = "diagnostics")]
            invocation: Some((ticket.sequence, ticket.reaction(), ticket.tag())),
        }
    }

    /// Use the selected method when a deadline replaces the original reaction.
    #[cfg(feature = "diagnostics")]
    pub(crate) fn callback_trace(
        &self,
        slot: BatchSlot,
        reaction: ReactionIndex,
        tag: Tag,
    ) -> crate::diagnostics::Callback<'i> {
        crate::diagnostics::Callback {
            scope: self.diagnostic_scope(),
            invocation: self.storage.invocation_values()[slot]
                .active
                .map(|row| (row.sequence, reaction, tag)),
        }
    }
    /// Return the validated local schedule.
    pub fn image(&self) -> &LocalScheduleView<'i> {
        self.prepared.image()
    }
    /// Returns the validated execution options.
    pub fn profile(&self) -> crate::execution::setup::ExecutionProfile {
        self.prepared.profile()
    }
    /// Issues a checked event or invocation sequence without wrapping.
    /// Imports physical evidence sampled outside machine mutation and admission gates.
    ///
    /// The epoch must match this execution and elapsed time cannot regress.
    /// New evidence restarts ingress and proof coordination; invalid evidence retains a timing failure instead of replacing the accepted sample.
    pub fn observe_clock(&mut self, sample: ClockSample) -> Result<(), ExecutionError> {
        self.observe_clock_after(sample, || None)
    }

    /// On rejection, retain an earlier failure published during callback execution.
    pub(crate) fn observe_clock_after(
        &mut self,
        sample: ClockSample,
        prior_failure: impl FnOnce() -> Option<ExecutionError>,
    ) -> Result<(), ExecutionError> {
        if sample.epoch != self.profile().epoch
            || self.sample.is_some_and(|old| sample.elapsed < old.elapsed)
        {
            self.failure
                .get_or_insert_with(|| prior_failure().unwrap_or(ExecutionError::Timing));
            return Err(ExecutionError::Timing);
        }
        if self.sample != Some(sample) {
            self.boundary.restart_ingress();
        }
        self.sample = Some(sample);
        Ok(())
    }
    /// Reads established evidence for the requested scope and inclusive bound.
    ///
    /// A complete result requires computational finality and no unresolved applicable external operations.
    /// This method does not advance proof cursors, sample a clock, or change future admission; the driver must first advance the machine to establish evidence.
    pub fn completion(
        &self,
        scope: CompletionScope,
        bound: crate::time::ProgressBound,
    ) -> Completion {
        if let Some(error) = self.failure {
            return Completion::Failed(error);
        }
        if self.lifecycle.abort {
            return Completion::Canceled(Terminal::Aborted);
        }
        let rows = self.storage.reactor_values();
        let check = |reactor: ReactorIndex, row: &ReactorState| {
            if row.effect_failed || row.effect_unknown {
                Completion::Failed(ExecutionError::Effect)
            } else if row.finality.is_some_and(|proof| proof >= bound)
                && !self.effects.pending(reactor, bound)
            {
                Completion::Complete
            } else {
                Completion::Pending
            }
        };
        match scope {
            CompletionScope::Reactor(reactor) => rows
                .get(reactor)
                .map_or(Completion::Failed(ExecutionError::Invocation), |row| {
                    check(reactor, row)
                }),
            CompletionScope::Enclave => {
                for (reactor, row) in rows.iter() {
                    let result = check(reactor, row);
                    if result != Completion::Complete {
                        return result;
                    }
                }
                Completion::Complete
            }
        }
    }
    /// Collects canonical work constraints for the bounded scoped-progress cursor.
    fn progress_facts(&self) -> ProgressFacts {
        ProgressFacts {
            stop: self.lifecycle.stop,
            shutdown_started: self.lifecycle.shutdown_started,
            horizon: self.sample.map_or_else(
                || crate::time::ProgressBound::ThroughTag(self.last_executed.unwrap_or(Tag::ZERO)),
                |s| crate::time::ProgressBound::ThroughTime(s.elapsed),
            ),
            sample: self.sample,
            startup: matches!(self.phase, Phase::Startup(..))
                || (self.modal.is_some() && self.active_invocations() == 0),
            pending_action: match self.phase {
                Phase::Propagate(Some(a), _) | Phase::Recur(a, _) => Some(a),
                _ => None,
            },
            current: self.current,
        }
    }
    /// Runs a turn under the matching admission gate and declared work quota.
    ///
    /// Control and effect maintenance precede ingress, ordinary work, and scoped proof coordination.
    /// A turn can yield before exhausting its quota, particularly for dispatch, release, lifecycle control, or invalidated proof.
    /// The returned transition defines the binding's next ownership or wait operation; no application callback executes here.
    pub fn advance<G: AdmissionGate>(
        &mut self,
        gate: &mut G,
    ) -> Result<Transition<E::Permits>, ExecutionError> {
        let mut output = StepOutput::new();
        self.advance_into(gate, &mut output, &mut ())?;
        Ok(self.checked_transition(output.take()))
    }

    /// Translates one machine handoff at a checked API boundary.
    fn checked_transition(&self, handoff: Handoff<E::Permits>) -> Transition<E::Permits> {
        match handoff {
            Handoff::Invoke { slot, permits } => {
                Transition::Dispatch(self.export_ticket(slot, permits))
            }
            Handoff::Publish(ticket) => Transition::Publish(ticket),
            Handoff::Release(payload) => Transition::Release(payload),
            Handoff::Pending(wait) => Transition::Pending(wait),
            Handoff::Continue => Transition::Continue,
            Handoff::Terminal(terminal) => Transition::Terminal(terminal),
        }
    }

    /// Issues the row retained by the previous turn when the driver still owns the admission grant.
    #[inline]
    pub(crate) fn resume_prepared(
        &mut self,
        gate: &mut impl AdmissionGate,
    ) -> Option<(BatchSlot, E::Permits, u32)> {
        if !matches!(self.phase, Phase::Prepare)
            || !self.can_retain_typed_result()
            || self.release.is_some()
            || self.lifecycle.authored.is_some()
            || self.needs_lifecycle_work()
            || !self.exclusive_work_available(gate)
            || !gate.matches_schedule(self.image(), self.profile().epoch)
        {
            return None;
        }
        let remaining = self
            .image()
            .local()
            .capacities
            .work_per_turn
            .checked_sub(1)?;
        let permits = self.effects.immediate_permits()?;
        let slot = self.issue_invocation();
        self.phase = Phase::Work;
        Some((slot, permits, remaining))
    }

    /// Writes one bounded machine turn into caller-owned transition storage.
    fn advance_into<G: AdmissionGate>(
        &mut self,
        gate: &mut G,
        output: &mut StepOutput<E::Permits>,
        typed: &mut impl RetainedResults<E::Permits>,
    ) -> Result<u32, ExecutionError> {
        debug_assert!(output.0.is_none());
        if !gate.matches_schedule(self.image(), self.profile().epoch) {
            self.failure.get_or_insert(ExecutionError::Invocation);
            return Err(ExecutionError::Invocation);
        }
        if self.batch.previewing {
            output.emit(Handoff::Pending(WaitSet {
                active_invocation: true,
                ..WaitSet::default()
            }));
            return Ok(0);
        }
        if !S::RANKED_READY {
            if self.lifecycle.abort
                || matches!(self.lifecycle.pending, Some(StopRequest::Abort))
                || self.failure.is_some()
            {
                self.boundary.cancel_publication();
            }
            if let Some(publication) = self.boundary.publication() {
                output.emit(Handoff::Publish(publication));
                return Ok(0);
            }
        }
        if let Some(payload) = self.release.take() {
            output.emit(Handoff::Release(payload));
            return Ok(0);
        }
        if self.lifecycle.state == LifecycleState::Ready {
            self.lifecycle.state = LifecycleState::Running;
        }
        // Publication knowledge belongs to this advance and its supplied canonical gate.
        let mut initial_floor = true;
        let mut remaining = self.image().local().capacities.work_per_turn;
        while remaining != 0 {
            self.check_guard(typed)?;
            if !self.needs_lifecycle_work() {
                let previous = remaining;
                match self.run_exclusive_work(gate, output, typed, &mut remaining) {
                    Ok(true) => return Ok(remaining),
                    Ok(false) if remaining < previous => {
                        initial_floor = false;
                        continue;
                    }
                    Ok(false) => {}
                    Err(error) => {
                        self.failure.get_or_insert(error);
                        return Err(error);
                    }
                }
            }
            remaining -= 1;
            if self.advance_boundary_unit(gate, output, typed, &mut initial_floor)? {
                return Ok(0);
            }
        }
        output.emit(Handoff::Continue);
        Ok(0)
    }
    /// Services one charged unit at the admission or lifecycle boundary.
    #[inline(never)]
    fn advance_boundary_unit<G: AdmissionGate>(
        &mut self,
        gate: &mut G,
        output: &mut StepOutput<E::Permits>,
        typed: &mut impl RetainedResults<E::Permits>,
        initial_floor: &mut bool,
    ) -> Result<bool, ExecutionError> {
        if self.needs_lifecycle_work() {
            match self.control_unit(gate, output, typed)? {
                ControlUnit::Charged => return Ok(false),
                ControlUnit::Handoff => return Ok(true),
                ControlUnit::Work => {}
            }
        } else if self.step_effects()? {
            return Ok(false);
        }
        let step = self.step_boundary(gate, output, initial_floor, typed);
        match step {
            Ok(true) => return Ok(true),
            Ok(false) => {}
            Err(error) => {
                self.failure.get_or_insert(error);
                return Err(error);
            }
        }
        if let Some(payload) = self.release.take() {
            output.emit(Handoff::Release(payload));
            return Ok(true);
        }
        Ok(false)
    }

    /// Advances control and effect obligations before ordinary work receives this unit.
    #[inline(never)]
    fn control_unit<G: AdmissionGate>(
        &mut self,
        gate: &mut G,
        output: &mut StepOutput<E::Permits>,
        typed: &mut impl RetainedResults<E::Permits>,
    ) -> Result<ControlUnit, ExecutionError> {
        if let Some(slot) = self.failed_publication() {
            if self.step_effects()? {
                return Ok(ControlUnit::Charged);
            }
            match self.step_failed_publication(output, typed) {
                Ok(WorkResult::Ready | WorkResult::CleanupRelease) => {
                    return Ok(ControlUnit::Handoff)
                }
                Ok(WorkResult::Progress) => {}
                Err(error) => {
                    // The current command cannot complete. Shutdown owns the remaining values.
                    self.storage.parts().invocations[slot]
                        .active
                        .as_mut()
                        .unwrap()
                        .state = State::Canceled;
                    return Err(error);
                }
            }
            if let Some(payload) = self.release.take() {
                output.emit(Handoff::Release(payload));
                return Ok(ControlUnit::Handoff);
            }
            return Ok(ControlUnit::Charged);
        }
        if self.lifecycle.pending.is_none()
            && matches!(self.lifecycle.stage, ShutdownStage::Commands)
        {
            if let Some((_, remaining)) = self.take_typed_effect(self.applying_slot()) {
                typed.discard(remaining)?;
                return Ok(ControlUnit::Charged);
            }
        }
        {
            if let Some(transition) = self.step_lifecycle_control(gate)? {
                if let Handoff::Terminal(terminal) = &transition {
                    typed.accepted(Accepted::End(*terminal, self.lifecycle.stop), self)?;
                }
                // The cooperative owner can charge another internal control unit before
                // it yields. Shared, delegated and clocked control retain their checkpoints.
                if matches!(transition, Handoff::Continue)
                    && self.can_retain_typed_result()
                    && !self.lifecycle.delegated
                    && self.lifecycle.authored.is_none()
                    && self.release.is_none()
                    && gate.exclusive_empty_revision().is_some()
                {
                    return Ok(ControlUnit::Charged);
                }
                if matches!(self.lifecycle.stage, ShutdownStage::Wait)
                    && matches!(transition, Handoff::Pending(_))
                {
                    // Effect reports and acknowledgments must progress during graceful drain.
                } else {
                    output.emit(transition);
                    return Ok(ControlUnit::Handoff);
                }
            }
        }
        if !matches!(
            self.lifecycle.stage,
            ShutdownStage::Normal | ShutdownStage::Wait
        ) {
            return Ok(ControlUnit::Charged);
        }
        if self.step_effects()? {
            return Ok(ControlUnit::Charged);
        }
        if matches!(self.lifecycle.stage, ShutdownStage::Wait) {
            output.emit(Handoff::Pending(WaitSet {
                effects: self.effects.any_pending(),
                lifecycle: true,
                ..WaitSet::default()
            }));
            return Ok(ControlUnit::Handoff);
        }
        Ok(ControlUnit::Work)
    }

    /// Finds the accepted result that must finish its local publication before failure cleanup.
    fn failed_publication(&self) -> Option<BatchSlot> {
        if self.failure.is_none()
            || self.lifecycle.abort
            || matches!(self.lifecycle.pending, Some(StopRequest::Abort))
        {
            return None;
        }
        self.applying_slot().filter(|slot| {
            self.storage.invocation_values()[*slot]
                .active
                .is_some_and(|active| matches!(active.state, State::Accepted(_)))
        })
    }

    /// Advances one accepted publication unit during fail-stop without selecting more work.
    fn step_failed_publication(
        &mut self,
        output: &mut StepOutput<E::Permits>,
        typed: &mut impl RetainedResults<E::Permits>,
    ) -> Result<WorkResult, ExecutionError> {
        if let Phase::Publish(port, _) = self.phase {
            // The deployment failure closes route publication. The installed value stays owned locally.
            self.phase =
                Phase::Propagate(None, self.prepared.image().enclave().port_triggers(port));
            return Ok(WorkResult::Progress);
        }
        debug_assert!(matches!(self.phase, Phase::Work | Phase::Propagate(..)));
        self.unit(None, output, Some(typed), &mut 0)
    }

    /// Retain device evidence independently of the execution's terminal cause.
    fn retain_effect(&mut self, update: EffectUpdate) -> Result<(), ExecutionError> {
        let mut parts = self.storage.parts();
        let row = parts
            .reactors
            .get_mut(update.reactor)
            .ok_or(ExecutionError::Effect)?;
        match update.outcome {
            DeferredOutcome::Committed => {
                row.commitments = row
                    .commitments
                    .checked_add(1)
                    .ok_or(ExecutionError::Effect)?
            }
            DeferredOutcome::Failed => {
                row.effect_failed = true;
            }
            DeferredOutcome::Unknown => {
                row.effect_unknown = true;
            }
        }
        Ok(())
    }

    /// Processes one deferred-effect update. Returns true when it consumes the accounting unit.
    fn step_effects(&mut self) -> Result<bool, ExecutionError> {
        match self.effects.step() {
            Ok(EffectStep::Resolved(update)) => {
                self.retain_effect(update)?;
                if update.outcome != DeferredOutcome::Committed {
                    self.failure.get_or_insert(ExecutionError::Effect);
                    return Err(ExecutionError::Effect);
                }
                return Ok(true);
            }
            Ok(EffectStep::Progress) => return Ok(true),
            Ok(EffectStep::Idle) => {}
            Err(error) => {
                self.failure.get_or_insert(error);
                return Err(error);
            }
        }
        Ok(false)
    }

    /// Advances isolated work and modal tests within the declared turn quota.
    ///
    /// This test helper omits admission, finality publication, deferred-effect progress, and lifecycle control.
    /// Production bindings use [`Self::advance`] with the matching admission gate.
    #[cfg(test)]
    pub(crate) fn advance_work(&mut self) -> Result<Transition<E::Permits>, ExecutionError> {
        if let Some(value) = self.release.take() {
            return Ok(Transition::Release(value));
        }
        if let Some(error) = self.failure {
            return Ok(Transition::Terminal(Terminal::Failed(error)));
        }
        if self.batch_waiting() {
            return Ok(Transition::Pending(WaitSet {
                active_invocation: true,
                ..WaitSet::default()
            }));
        }
        let quota = self.prepared.image().local().capacities.work_per_turn;
        let mut output = StepOutput(None);
        for _ in 0..quota {
            match self.unit(None, &mut output, None::<&mut ()>, &mut 0) {
                Ok(WorkResult::Ready | WorkResult::CleanupRelease) => {
                    return Ok(self.checked_transition(output.take()))
                }
                Ok(WorkResult::Progress) => {}
                Err(error) => {
                    self.failure.get_or_insert(error);
                    return Err(error);
                }
            }
            if let Some(value) = self.release.take() {
                return Ok(Transition::Release(value));
            }
        }
        Ok(Transition::Continue)
    }
    /// Applies one canonical work unit without invoking application or device callbacks.
    #[inline(always)]
    fn unit<R: RetainedResults<E::Permits>>(
        &mut self,
        earliest: Option<Tag>,
        output: &mut StepOutput<E::Permits>,
        typed: Option<&mut R>,
        extra: &mut u32,
    ) -> Result<WorkResult, ExecutionError> {
        if self.modal.is_some() || !matches!(self.phase, Phase::Work | Phase::Propagate(..)) {
            let committed = if R::CAPTURE {
                self.modal.as_ref().and_then(ModalWork::committed)
            } else {
                None
            };
            let previous = self.current;
            let result = self.step_phase(output, extra)?;
            if let Some(binding) = typed {
                if let Some((target, tag)) = committed {
                    self.observe_accepted(binding, Accepted::Mode(target, tag))?;
                }
                self.verify_completion(previous, binding)?;
            }
            return Ok(result);
        }
        let phase = self.phase;
        let step = match phase {
            Phase::Propagate(action, triggers) if !self.propagate(action, triggers, extra) => {
                WorkStep::Progress
            }
            Phase::Work | Phase::Propagate(..) => {
                self.phase = Phase::Work;
                self.step_work(earliest, typed, extra)?
            }
            _ => unreachable!("current-tag work"),
        };
        self.finish_work_step(step, extra, output)
    }

    /// Resumes a phase outside current-tag publication and dispatch.
    #[inline(never)]
    fn step_phase(
        &mut self,
        output: &mut StepOutput<E::Permits>,
        extra: &mut u32,
    ) -> Result<WorkResult, ExecutionError> {
        if self.modal.is_some() {
            return Ok(WorkResult::from_ready(output.store(self.step_modal()?)));
        }

        let phase = self.phase;
        let step = match phase {
            Phase::CheckRoute { .. } => return Err(ExecutionError::Invocation),
            Phase::Publish(port, routes) => {
                return Ok(WorkResult::from_ready(
                    output.store(self.step_publication(port, routes)?),
                ))
            }
            Phase::Startup(timers, index) => {
                return Ok(WorkResult::from_ready(
                    output.store(self.step_startup(timers, index)?),
                ))
            }
            Phase::Work | Phase::Propagate(..) => unreachable!("current-tag work"),
            Phase::Recur(action, tag) => {
                return Ok(WorkResult::from_ready(
                    output.store(self.step_recurrence(action, tag)?),
                ))
            }
            Phase::Select(cursor, uniform, best) => self.step_selection(cursor, uniform, best)?,
            Phase::Prepare => return self.step_preparation(output),
            Phase::CleanActions(_) | Phase::CleanPorts(_) => {
                if let Some(payload) = self.detach_current_value() {
                    return Ok(self.release_current_value(payload, output));
                }
                if self.lifecycle.yield_after_tag && self.current.is_none() {
                    output.emit(Handoff::Continue);
                    return Ok(WorkResult::Ready);
                }
                WorkStep::Progress
            }
        };
        self.finish_work_step(step, extra, output)
    }

    /// Prepares the selected reaction or reports any reasons to yield after this step.
    #[inline(always)]
    fn finish_work_step(
        &mut self,
        step: WorkStep,
        extra: &mut u32,
        output: &mut StepOutput<E::Permits>,
    ) -> Result<WorkResult, ExecutionError> {
        Ok(WorkResult::from_ready(match step {
            WorkStep::Selected(reaction) => return self.prepare_selected(reaction, extra, output),
            WorkStep::Progress if self.lifecycle.authored.is_some() => {
                output.emit(Handoff::Continue)
            }
            WorkStep::Progress
                if !S::RANKED_READY
                    && self.selection.waits_at(self.boundary.revision())
                    && matches!(self.phase, Phase::Work) =>
            {
                output.emit(Handoff::Pending(WaitSet {
                    routes: true,
                    ..WaitSet::default()
                }))
            }
            WorkStep::Progress => false,
            WorkStep::Idle => output.emit(Handoff::Pending(WaitSet {
                input: self.active_invocations() == 0,
                active_invocation: self.active_invocations() > 0,
                effects: self.effects.any_pending(),
                ..WaitSet::default()
            })),
        }))
    }
    /// Starts cleanup or preserves current inputs for inclusive shutdown.
    fn finish_ordinary_work(&mut self) {
        if self.lifecycle.inclusive
            && !self.lifecycle.shutdown_started
            && self.current.is_some()
            && self.current == self.lifecycle.stop
        {
            // Drain future events before injecting shutdown. Retain current inputs
            // until shutdown reactions have observed them.
            self.phase = Phase::Work;
            self.lifecycle.stage = ShutdownStage::Admissions(None);
        } else {
            self.phase = Phase::CleanActions(self.take_action_cleanup());
        }
    }

    /// Transfers the remaining bounds on current-tag action values to cleanup.
    fn take_action_cleanup(&mut self) -> Keys<ActionIndex> {
        self.action_cleanup
            .take()
            .map_or_else(Keys::empty, |(first, last)| Keys::inclusive(first, last))
    }

    /// Detaches one current-tag value or advances to the next cleanup phase.
    fn detach_current_value(&mut self) -> Option<PayloadHandle> {
        match &mut self.phase {
            Phase::CleanActions(keys) => {
                if let Some(action) = keys.next() {
                    self.storage.parts().actions[action].value.take()
                } else {
                    self.phase = Phase::CleanPorts(self.prepared.image().enclave().ports().keys());
                    None
                }
            }
            Phase::CleanPorts(keys) => {
                if let Some(port) = self.storage.next_cleanup_port(keys) {
                    self.storage.parts().ports[port].value.take()
                } else {
                    #[cfg(feature = "telemetry")]
                    if let Some(state) = &self.observer.0 {
                        if self.current.is_some() {
                            state.record_completed_tag(std::time::Instant::now());
                        }
                    }
                    self.current = None;
                    self.phase = Phase::Work;
                    None
                }
            }
            _ => unreachable!("expected current-tag cleanup"),
        }
    }

    /// Returns one current-tag value after the cleanup cursor advances.
    fn release_current_value(
        &mut self,
        payload: PayloadHandle,
        output: &mut StepOutput<E::Permits>,
    ) -> WorkResult {
        if self.lifecycle.authored.is_some() {
            // The driver must observe the authored stop before it releases the value.
            self.release = Some(payload);
            output.emit(Handoff::Continue);
            WorkResult::Ready
        } else {
            output.emit(Handoff::Release(payload));
            WorkResult::CleanupRelease
        }
    }

    /// Applies one modal cursor result without invoking payload code.
    #[inline(never)]
    fn step_modal(&mut self) -> Result<Option<Handoff<E::Permits>>, ExecutionError> {
        let modal = self.modal.as_mut().unwrap();

        let step = modal.unit(self.prepared.image(), &mut self.storage.parts())?;
        match step {
            ModalStep::Continue => {}
            ModalStep::Finished => self.modal = None,
            ModalStep::DiscardEvent(payload) => {
                self.release = payload;
                if let Some(slot) = self.applying_slot() {
                    let mut parts = self.storage.parts();
                    let state = &mut parts.invocations[slot].active.as_mut().unwrap().state;
                    if let State::Accepted(ResultPlan::Journal(capacity)) = state {
                        if capacity.recycled > 0 {
                            capacity.recycled -= 1;
                            capacity.events += 1;
                        }
                    }
                }
            }
            ModalStep::Release(payload) => self.release = Some(payload),
            ModalStep::Reinsert(event) => {
                self.storage.parts().events.push(event).map_err(|event| {
                    self.release = event.payload;
                    ExecutionError::Capacity {
                        resource: "modal events",
                    }
                })?;
            }
            ModalStep::Create { target, tag } => {
                let sequence = self.next_sequence()?;
                self.storage
                    .parts()
                    .events
                    .push(Event {
                        tag,
                        sequence,
                        target,
                        payload: None,
                        suspended: None,
                        modal_revision: self.modal_revision,
                    })
                    .map_err(|_| ExecutionError::Capacity {
                        resource: "modal events",
                    })?;
                if let Some(slot) = self.applying_slot() {
                    self.use_result_capacity(slot, true);
                }
            }
        }
        Ok(None)
    }

    /// Prioritizes accepted report commands before event delivery or reaction selection.
    #[inline(always)]
    fn step_work(
        &mut self,
        earliest: Option<Tag>,
        mut typed: Option<&mut impl RetainedResults<E::Permits>>,
        extra: &mut u32,
    ) -> Result<WorkStep, ExecutionError> {
        let Some(slot) = self.applying_slot() else {
            return self.step_event(earliest, extra, typed);
        };
        let active = self.storage.invocation_values()[slot]
            .active
            .expect("applying invocation");
        if self.effects.applying_report(slot, active.sequence) {
            return Ok(WorkStep::Progress);
        }
        match active.state {
            State::Accepted(ResultPlan::Port(port)) => {
                let Some(typed) = typed.as_deref_mut() else {
                    return Ok(WorkStep::Progress);
                };
                if !self.publish_single_port(slot, port, typed, extra)? {
                    return Ok(WorkStep::Progress);
                }
            }
            State::Accepted(ResultPlan::Empty) => {}
            _ => {
                let journal = self.storage.parts().commands;
                let remaining = journal.len();
                if let Some(typed) = typed.as_deref_mut() {
                    if let Some((effect, tag)) = journal.pop_planned_at() {
                        self.step_typed_result(slot, effect, tag, remaining, typed)?;
                        return Ok(WorkStep::Progress);
                    }
                } else if journal.planned_front().is_some() {
                    return Ok(WorkStep::Progress);
                }
                if let Some(command) = journal.pop() {
                    self.apply_report_command(slot, command, None, typed)?;
                    return Ok(WorkStep::Progress);
                }
            }
        }
        // Ranked selection drains due events before it reserves this sequence. A port-only
        // result cannot enqueue an event. Every inbound enqueue consumes a newer sequence.
        let ready_frontier = S::RANKED_READY
            && matches!(
                active.state,
                State::Accepted(ResultPlan::Empty | ResultPlan::Port(_))
            )
            && self.sequence == active.sequence
            && earliest.is_none_or(|floor| floor > self.invocation_tag());
        self.retire_invocation(slot);
        if self.failure.is_some() {
            return Ok(WorkStep::Progress);
        }
        if ready_frontier {
            return self.select_ready();
        }
        if self.active_invocations() > 0 {
            return Ok(WorkStep::Idle);
        }
        self.step_event(earliest, extra, typed)
    }
}
