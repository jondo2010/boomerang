//! Ownership exchanged when a selected reaction leaves and returns to the machine.
//!
//! The machine issues an [`Invocation`](crate::execution::invocation::Invocation) after work selection and bounded permit preparation.
//! The driver retains that ticket through physical-release waits and callback entry.
//! Deadline replacement changes the selected callback, while the ticket retains the original reaction identity.
//! The caller returns each ticket exactly once through actual-return accounting or cancellation.
//! Batch callers retain journals until `import_report` accepts them in dispatch order.
//!
//! Callback bindings stage logical effects as [`Command`](crate::execution::invocation::Command) values in an [`InvocationBuffer`](crate::execution::invocation::InvocationBuffer) or equivalent bounded storage.
//! After the actual callback outcome is known, [`InvocationReport`](crate::execution::invocation::InvocationReport) borrows those command slots for validation and transfer.
//! The machine validates the complete journal before it consumes any command.
//! Rejected journal entries remain caller-owned, including their payload release obligations.
//!
//! Logical commands differ from external device outcomes.
//! [`CallbackOutcome`](crate::execution::invocation::CallbackOutcome) reports the callback result and its output report. It cannot reverse a physical operation.
//! The machine retains known device outcomes even when subsequent command validation fails.
//!
//! A ticket represents one selected reaction of a reactor instance at one logical tag.
//! Port commands publish values to same-tag dataflow; action commands create later tagged deliveries.
//! A mode command selects a declared transition in that reactor's scope tree.
//! An external device call remains a binding operation with separately reported commitment evidence.

use crate::{
    sched::effects::{DirectOutcome, OutputOutcome},
    storage::{BatchSlot, PayloadHandle},
    time::{ExecutionEpoch, Tag},
};
use boomerang_runtime_types::image::*;
use core::time::Duration;

/// Classifies an actual callback return before command-journal access or adapter bookkeeping.
///
/// Both the shared driver and native panic-supervision wrapper check the selected callback's contract.
pub fn callback_failure(
    outcome: &CallbackOutcome,
    contract: Option<EffectContract>,
) -> Option<crate::error::ExecutionError> {
    use crate::error::ExecutionError;
    match (contract, outcome.effect) {
        (_, OutputOutcome::Direct(DirectOutcome::Failed | DirectOutcome::Unknown)) => {
            return Some(ExecutionError::Effect);
        }
        (None, OutputOutcome::NotReported)
        | (Some(EffectContract::Unsupervised), OutputOutcome::Unsupervised)
        | (Some(EffectContract::Supervised), OutputOutcome::Direct(_)) => {}
        (Some(EffectContract::Supervised), report) if report.is_pending() => {}
        (Some(_), OutputOutcome::NotReported | OutputOutcome::Unsupervised) => {
            return Some(ExecutionError::Effect);
        }
        _ => return Some(ExecutionError::Invocation),
    }
    outcome.failed.then_some(ExecutionError::Invocation)
}

/// What actually occurred after the driver selected start behavior for a ticket.
///
/// A handler identity records replacement of the ordinary body.
/// `Skipped` records that no callback ran; failure variants preserve the attempted callback classification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActualInvocation {
    /// The ordinary body ran.
    Body,
    /// This replacement handler ran.
    Handler(#[doc = "Replacement reaction that actually ran."] ReactionIndex),
    /// This replacement handler failed. The ordinary body did not run.
    HandlerFailed(#[doc = "Replacement reaction that actually failed."] ReactionIndex),
    /// The binding skipped this invocation.
    Skipped,
    /// A callback failed.
    Failed,
}

/// A logical state change staged by a callback for later machine validation.
///
/// The machine checks each destination against the actual body or handler's compiled declarations.
/// These commands do not represent external device commitment; the invocation report carries that separate outcome.
#[derive(Debug)]
pub enum Command {
    /// Request lifecycle control after preceding journal commands.
    Stop(#[doc = "Authorized stop request."] crate::sched::lifecycle::StopRequest),
    #[cfg(feature = "replay")]
    /// Wake a logical action at an exact future tag without a payload.
    WakeAt {
        /// Declared action destination.
        action: ActionIndex,
        /// Delivery tag including the microstep.
        tag: Tag,
    },
    /// Transfer a payload into an action event.
    Schedule {
        /// Declared action destination.
        action: ActionIndex,
        /// Additional delay added to the action's declared minimum delay before scheduling.
        delay: Duration,
        /// Moved payload identity, or an executor-owned unit value.
        payload: Option<PayloadHandle>,
    },
    /// Publish a declared port and activate its compiled triggers.
    SetPort {
        /// Declared output port.
        port: PortIndex,
        /// Moved value identity.
        payload: PayloadHandle,
    },
    /// Apply the invoked reaction's exact declared mode effect.
    Mode(#[doc = "Exact declared mode effect staged by the callback."] ModeEffectImage),
}

/// Logical effect metadata borrowed from a callback result before payload transfer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandEffect {
    /// Requests lifecycle control in authored order.
    Stop(#[doc = "Authored stop request."] crate::sched::lifecycle::StopRequest),
    #[cfg(feature = "replay")]
    /// Wake a logical action at an exact future tag without a payload.
    WakeAt {
        /// Declared action destination.
        action: ActionIndex,
        /// Delivery tag including the microstep.
        tag: Tag,
    },
    /// Schedules an action using an authored delay.
    Schedule {
        /// Compiled action destination.
        action: ActionIndex,
        /// Delay in addition to the action's minimum.
        delay: Duration,
    },
    /// Sets a port at the invocation tag.
    SetPort(#[doc = "Compiled port destination."] PortIndex),
    /// Requests the declared transition for the reaction.
    Mode(#[doc = "Compiled modal effect."] ModeEffectImage),
}

impl Command {
    /// Returns logical effect metadata without transferring ownership.
    pub(crate) fn effect(&self) -> CommandEffect {
        match *self {
            #[cfg(feature = "replay")]
            Self::WakeAt { action, tag } => CommandEffect::WakeAt { action, tag },
            Self::Stop(request) => CommandEffect::Stop(request),
            Self::Schedule { action, delay, .. } => CommandEffect::Schedule { action, delay },
            Self::SetPort { port, .. } => CommandEffect::SetPort(port),
            Self::Mode(effect) => CommandEffect::Mode(effect),
        }
    }

    /// Returns the epoch of any materialized payload.
    pub(crate) fn payload_epoch(&self) -> Option<ExecutionEpoch> {
        match self {
            Self::Schedule { payload, .. } => payload.as_ref().map(PayloadHandle::epoch),
            Self::SetPort { payload, .. } => Some(payload.epoch()),
            _ => None,
        }
    }
}

/// Logical output backing available to an exclusive sequential worker.
pub(crate) enum ResultCommands<'a> {
    /// Compatibility binding owns its command slots until acceptance.
    Borrowed(&'a mut [Option<Command>]),
    /// The worker owns a preflight receipt or provisional journal entries awaiting rejection.
    Provisional(Option<crate::sched::machine::ResultPlan>),
}

/// Fixed command slots filled by the binding outside scheduler mutation.
///
/// Completion borrows these slots and consumes commands only after whole-journal validation succeeds.
/// Unconsumed commands and their payload handles remain caller-owned after rejection.
pub struct InvocationBuffer<const N: usize> {
    /// Fixed command slots filled outside machine mutation.
    slots: [Option<Command>; N],
    /// Next slot to examine before the next report borrow.
    next: usize,
}

impl<const N: usize> Default for InvocationBuffer<N> {
    /// Creates a bounded command journal with every slot empty.
    fn default() -> Self {
        Self {
            slots: core::array::from_fn(|_| None),
            next: 0,
        }
    }
}

impl<const N: usize> InvocationBuffer<N> {
    /// Stages a command or returns ownership when full.
    pub fn push(&mut self, command: Command) -> Result<(), Command> {
        while self.next < N {
            let index = self.next;
            self.next += 1;
            if self.slots[index].is_none() {
                self.slots[index] = Some(command);
                return Ok(());
            }
        }
        Err(command)
    }
    /// Borrows all fixed journal slots for an invocation report.
    ///
    /// The returned slice includes empty slots; its total length must fit the image's command bound.
    /// Accepted transfer removes each occupied command, while validation rejection retains those commands for the binding.
    pub fn commands(&mut self) -> &mut [Option<Command>] {
        self.next = 0;
        &mut self.slots
    }
}

/// The completed invocation classification, direct-effect evidence, and borrowed command slots.
///
/// Machine completion first validates the ticket and retains physical outcome evidence.
/// It then validates the complete bounded journal before moving commands into scheduler ownership.
/// A rejected journal cannot imply rollback of commitments already reported.
pub struct InvocationReport<'a> {
    /// Actual body, replacement handler, failure, or skip; a skip attempts no callback.
    pub actual: ActualInvocation,
    /// Result at the declared physical commitment boundary.
    pub effect: OutputOutcome,
    /// Staged commands. A successful transfer empties each occupied slot.
    pub commands: &'a mut [Option<Command>],
}

/// Address-only identity of the borrowed compiled Enclave name.
///
/// The image borrow keeps these bytes alive. Equality never dereferences the address.
/// Epochs distinguish live instances and replacement runs of the same compiled Enclave.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct InvocationOrigin {
    /// Borrowed identifier's data address, retained only for equality.
    address: usize,
    /// Identifier length distinguishes names that share a string prefix address.
    length: usize,
}

impl InvocationOrigin {
    /// Captures a borrowed image identifier without retaining a raw pointer or allocating.
    pub(crate) fn new(name: &str) -> Self {
        Self {
            address: name.as_ptr() as usize,
            length: name.len(),
        }
    }
}

/// An owned ticket for one accountable invocation in a bounded machine batch.
///
/// A custom executor returns the ticket to complete or cancel the dispatched invocation.
/// Its permit value remains associated with the original invocation identity even when a deadline selects a replacement handler.
/// Dropping the ticket does not report an actual outcome or clear the machine's active accounting.
#[derive(Debug)]
pub struct Invocation<P = ()> {
    /// Pre-reserved operation permits. The direct-only policy uses a zero-sized value.
    pub permits: P,
    /// Borrowed compiled Enclave identity, independent of the shared clock timeline.
    pub(crate) origin: InvocationOrigin,
    /// Reserved active row in the issuing machine.
    pub(crate) slot: BatchSlot,
    /// Checked reuse generation of the active row.
    pub(crate) generation: u64,
    /// Execution timeline that issued this ticket.
    pub(crate) epoch: ExecutionEpoch,
    /// Unique invocation sequence checked when the report returns.
    pub(crate) sequence: u64,
    /// Ordinary reaction selected before deadline replacement.
    pub(crate) reaction: ReactionIndex,
    /// Logical tag assigned to the invocation.
    pub(crate) tag: Tag,
}

impl<P> Invocation<P> {
    /// Returns the reserved lane for this invocation.
    pub fn slot(&self) -> BatchSlot {
        self.slot
    }
    /// Returns the requested ordinary reaction.
    pub fn reaction(&self) -> ReactionIndex {
        self.reaction
    }
    /// Returns the executable logical tag.
    pub fn tag(&self) -> Tag {
        self.tag
    }
    /// Returns the execution timeline.
    pub fn epoch(&self) -> ExecutionEpoch {
        self.epoch
    }
}

/// An actual callback return whose logical journal remains in the binding.
///
/// The machine accepts this header before it imports journals in dispatch order.
/// Each header retains its ticket and pre-reserved deferred permits until identity validation succeeds.
#[derive(Debug)]
pub struct Returned<P> {
    /// Original issued ticket and its returned operation permits.
    pub invocation: Invocation<P>,
    /// Body, replacement, failure, or cancellation that actually occurred.
    pub actual: ActualInvocation,
    /// Output report, independent of logical command acceptance.
    pub effect: OutputOutcome,
    /// Adapter or callback-entry error reported with the actual outcome.
    pub error: Option<crate::error::ExecutionError>,
}

/// Ownership returned to the caller after identity rejection.
#[derive(Debug)]
pub struct Rejected<T> {
    /// Reason the machine rejected this identity.
    pub error: crate::error::ExecutionError,
    /// Unchanged caller-owned ticket and permits.
    pub item: T,
}

/// A machine-issued identity for one validated return header.
///
/// Dropping this key does not release the invocation's accounting obligation.
#[derive(Debug)]
pub struct ReportKey {
    /// Borrowed compiled Enclave identity from the validated ticket.
    pub(crate) origin: InvocationOrigin,
    /// Timeline that issued the original ticket.
    pub(crate) epoch: ExecutionEpoch,
    /// Dispatch sequence retained through canonical import.
    pub(crate) sequence: u64,
    /// Reserved active row.
    pub(crate) slot: BatchSlot,
    /// Reuse generation that rejects earlier occupants of the same row.
    pub(crate) generation: u64,
}

/// Result of an attempt to import a validated return's logical commands.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImportStatus {
    /// An earlier invocation still owns the canonical import position.
    Waiting,
    /// The machine accepted every occupied command slot.
    Accepted,
}

/// The immediate physical outcome and callback success returned by [`crate::execution::driver::Bindings`].
///
/// Timing converts this value into the actual body or handler classification.
/// The command journal remains in the binding for separate report submission to the machine.
#[derive(Clone, Copy, Debug)]
pub struct CallbackOutcome {
    /// Result at the driver's declared commitment boundary.
    pub effect: OutputOutcome,
    /// The callback failed after the reported physical outcome.
    pub failed: bool,
}

impl CallbackOutcome {
    /// The binding could not resolve the selected callback or its inputs.
    pub const INVALID_CALLBACK: Self = Self {
        failed: true,
        ..Self::unit()
    };

    /// Reports an ordinary successful unit-returning body.
    pub const fn unit() -> Self {
        Self {
            effect: OutputOutcome::NotReported,
            failed: false,
        }
    }
}
