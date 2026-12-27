//! Accounting for external operations performed by reaction bindings.
//!
//! An effect is an operation outside scheduler state, such as a device write or a transmitted command.
//! A supervised binding defines the acceptance boundary that makes that operation a commitment.
//! An unsupervised effect requires physical release but supplies no commitment evidence.
//! Commitment is separate from callback return, device submission, and physical application.
//! Failure preserves known commitments; it does not imply rollback or automatic replay.
//!
//! A callback reports an immediate result through [`OutputOutcome`](crate::sched::effects::OutputOutcome).
//! A deferred external operation tracks its outcome separately from callback return, usually through a device acknowledgment.
//! For example, a reaction submits a device command whose acceptance becomes known through a separate driver report.
//! Deferred describes outcome reporting; the binding can submit the operation during the callback.
//! For a deferred operation, the machine first reserves bounded records before it dispatches the invocation.
//! The binding marks a permit submitted before an acknowledgment can arrive.
//! The returned invocation report transfers its submission evidence to the selected [`EffectPolicy`](crate::sched::effects::EffectPolicy).
//! Later driver acknowledgments resolve those operations through bounded maintenance steps.
//! Early acknowledgments remain recorded until the invocation's submission report returns.
//!
//! The machine combines resolved outcomes in each owning reactor's [`EffectSummary`](crate::sched::effects::EffectSummary).
//! A reactor's completion requires its computational finality and resolved applicable effects.
//! Another reactor's unresolved operations do not join that direct-effect scope.
//! No observer service is required for effect accounting.
//!
//! [`NoDeferred`](crate::sched::effects::NoDeferred) supplies the direct-only policy with zero-sized permits and no deferred-operation storage.
//! The `deferred-effects` feature also provides `BoundedDeferred` for fixed-capacity operation and acknowledgment records.
//! Neither policy calls devices or application callbacks; bindings perform those operations outside machine mutation.
//!
//! Here, direct means that an operation belongs to the executing reactor instance's external-effect boundary.
//! It does not mean a port connection to a downstream reactor.
//! Publishing a Boomerang port through `Command::SetPort` changes logical state and triggers dataflow; it does not itself establish external commitment.
//! An effectful reaction reports either a supervised outcome or an unsupervised return.
//! Output observation, including future cosimulation observation, combines these outcomes with computational finality instead of treating a port write as completion.

#[cfg(feature = "deferred-effects")]
mod deferred;
#[cfg(all(test, feature = "deferred-effects"))]
mod test;

pub use boomerang_runtime_types::effects::{DirectOutcome, OutputOutcome};
use boomerang_runtime_types::image::{LocalCapacityImage, ReactionIndex, ReactorIndex};
#[cfg(feature = "deferred-effects")]
pub use deferred::{BoundedDeferred, CompletionHandle, PermitIndex, Permits};

use crate::{
    error::{ExecutionError, SetupError},
    time::{ExecutionEpoch, ProgressBound, Tag},
};

/// Known external outcomes owned directly by one reactor.
///
/// The machine combines immediate invocation outcomes with resolved deferred operations in this summary.
/// It excludes operations owned by other reactors and does not claim that a commitment has physically applied at a device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EffectSummary {
    /// Number of known commitments, including resolved deferred operations.
    pub commitments: u64,
    /// A declared operation failed.
    pub failed: bool,
    /// An external outcome remains unknown.
    pub unknown: bool,
}

/// The invocation contract used to prepare deferred-operation capacity before dispatch.
///
/// Its epoch, sequence, reactor, and tag identify the accountable invocation.
/// The machine reserves the maximum permitted quota for the body or its replacement handler before it releases the ticket to bindings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EffectReservation {
    /// Reserved invocation lane for constant-time return accounting.
    pub slot: crate::storage::BatchSlot,
    /// Execution timeline.
    pub epoch: ExecutionEpoch,
    /// Checked invocation sequence.
    pub sequence: u64,
    /// Direct-effect owner.
    pub reactor: ReactorIndex,
    /// Invocation tag.
    pub tag: Tag,
    /// Maximum device submissions for this invocation.
    pub quota: u32,
}

/// A driver acknowledgment or timeout result for one submitted external operation.
///
/// The ledger retains this evidence until submission is confirmed and the owning reactor summary consumes it.
/// `Committed` means the binding's acceptance boundary was crossed, not necessarily physical application.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeferredOutcome {
    /// The driver's acceptance boundary was crossed.
    Committed,
    /// The operation failed before declared commitment.
    Failed,
    /// External commitment remains possible.
    Unknown,
}

/// Resolved evidence transferred from the operation ledger to one reactor summary.
///
/// The machine applies this update exactly once during an effect maintenance unit.
/// After folding it, the operation record becomes reusable while its retained identity history rejects stale or contradictory outcomes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EffectUpdate {
    /// Reactor that owns the device operation.
    pub reactor: ReactorIndex,
    /// Retained driver outcome.
    pub outcome: DeferredOutcome,
}

/// Result of one bounded maintenance call to [`EffectPolicy::step`].
///
/// The machine charges a work unit for `Progress` and `Resolved`.
/// `Idle` permits other scheduler work in the same unit; it does not prove that external operations have finished.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectStep {
    /// No queued maintenance remains. Submitted operations can still await a driver acknowledgment.
    Idle,
    /// One maintenance unit completed without a resolved outcome for the reactor summary.
    Progress,
    /// One operation resolved. The machine must retain this outcome in the owning reactor's summary.
    Resolved(
        #[doc = "Resolved operation outcome transferred from the ledger to its reactor summary."]
        EffectUpdate,
    ),
}

/// The machine's selected accounting policy for deferred external operations.
///
/// Before dispatch, the machine repeatedly prepares the same invocation request until permits are ready.
/// Callbacks borrow those permits and mark actual submissions before device access.
/// After callback return, the machine transfers permit evidence through `report` and advances maintenance with `step`.
///
/// Each preparation, cancellation, or maintenance call performs at most one record-oriented unit.
/// Implementations retain unresolved obligations and known outcomes without calling devices, application code, or general allocation.
/// The direct-only policy supplies zero-sized permits and idle maintenance instead of optional deferred state.
pub trait EffectPolicy {
    /// The owned pre-dispatch permits carried by a ticket and returned with its report.
    ///
    /// The policy validates their epoch and invocation identity before consuming submission evidence.
    type Permits: core::fmt::Debug;
    /// Reports whether deferred operation permits exist.
    fn supports_deferred(&self) -> bool;

    /// Supplies permits when preparation requires no reservation or policy mutation.
    /// Policies with per-invocation work use the charged preparation operation.
    fn immediate_permits(&self) -> Option<Self::Permits> {
        None
    }

    /// Validates concrete resources before application initialization.
    fn validate(
        &self,
        capacities: LocalCapacityImage,
        epoch: ExecutionEpoch,
    ) -> Result<(), SetupError<'static>>;
    /// Advances one preparation unit for the invocation that awaits dispatch.
    ///
    /// `None` means preparation remains incomplete; the machine repeats the same request on a later accounting unit.
    /// A call can inspect an occupied slot instead of reserving a row.
    /// `Some` transfers the completed permit set into the ticket; no callback executes here.
    fn prepare(
        &mut self,
        request: EffectReservation,
    ) -> Result<Option<Self::Permits>, ExecutionError>;
    /// Releases one partial-preparation unit when control policy cancels an unissued invocation.
    ///
    /// The machine retains that invocation until this method returns true for complete permit return.
    fn cancel_preparation(&mut self) -> Result<bool, ExecutionError>;
    /// Reads the number of device submissions before ownership transfer.
    fn submitted(&self, permits: &Self::Permits) -> u32;
    /// Accepts ownership of the returned invocation permits for later bounded application.
    ///
    /// `slot` and `sequence` come from the validated machine ticket.
    /// Setup reserves one empty report row for each issued lane.
    /// Implementations retain returned permits even when their internal identity fails validation.
    /// The machine continues maintenance before applying that invocation's logical commands.
    fn report(
        &mut self,
        slot: crate::storage::BatchSlot,
        sequence: u64,
        reaction: ReactionIndex,
        permits: Self::Permits,
    ) -> Result<(), ExecutionError>;
    /// Reports whether this lane and sequence still own unapplied permit entries.
    ///
    /// The machine keeps the invocation active while these entries prevent command application.
    fn applying_report(&self, slot: crate::storage::BatchSlot, sequence: u64) -> bool;
    /// Applies at most one maintenance unit and reports its accounting result.
    ///
    /// The machine consumes a work unit for [`EffectStep::Progress`] or [`EffectStep::Resolved`].
    /// [`EffectStep::Idle`] leaves that unit available for other scheduler work.
    /// Use [`Self::any_pending`] to test unresolved obligations; an idle ledger can still await a device acknowledgment.
    fn step(&mut self) -> Result<EffectStep, ExecutionError>;
    /// Retire one unit of pending work after abort or failure, once all invocation reports have returned.
    /// Preserve queued acknowledgments and resolve remaining submissions as unknown without waiting.
    /// The machine repeats this call while [`Self::any_pending`] holds.
    fn cancel_pending(&mut self) -> Result<EffectStep, ExecutionError>;
    /// Reports whether any operation still has an obligation.
    fn any_pending(&self) -> bool;
    /// Projects terminal outcomes still held in live records for the requested reactor.
    ///
    /// The machine adds these to its folded summary when queried, so a known outcome remains visible before the next maintenance turn.
    /// An implementation must avoid counting evidence already transferred into that summary.
    fn unfolded_summary(&self, reactor: ReactorIndex) -> EffectSummary;
    /// Checks obligations owned by this reactor at tags covered by the requested bound.
    ///
    /// Completion queries combine this result with computational finality.
    /// Operations owned by unrelated reactors do not block this direct-effect scope.
    fn pending(&self, reactor: ReactorIndex, bound: ProgressBound) -> bool;
}

/// The direct-only effect policy selected when no invocation declares deferred operations.
///
/// Its policy value and permit type have zero size.
/// Immediate outcomes still enter the machine's reactor summaries; this policy needs no operation records or acknowledgment ingress.
pub struct NoDeferred;

impl EffectPolicy for NoDeferred {
    /// Zero-sized permit value for the direct-only policy.
    type Permits = ();
    /// Reports that this policy excludes deferred operations.
    fn immediate_permits(&self) -> Option<Self::Permits> {
        Some(())
    }

    fn supports_deferred(&self) -> bool {
        false
    }
    /// Rejects declared deferred-operation or acknowledgment capacity.
    fn validate(
        &self,
        c: LocalCapacityImage,
        _: ExecutionEpoch,
    ) -> Result<(), SetupError<'static>> {
        if c.deferred_operations > 0 || c.acknowledgments > 0 {
            Err(SetupError::Unsupported {
                capability: "deferred effects",
            })
        } else {
            Ok(())
        }
    }
    /// Returns zero-sized permits only when the invocation declares no deferred quota.
    fn prepare(&mut self, request: EffectReservation) -> Result<Option<()>, ExecutionError> {
        if request.quota > 0 {
            Err(ExecutionError::Invocation)
        } else {
            Ok(Some(()))
        }
    }
    /// Completes cancellation immediately because no preparation state exists.
    fn cancel_preparation(&mut self) -> Result<bool, ExecutionError> {
        Ok(true)
    }
    /// Returns zero because this policy has no deferred submission records.
    fn submitted(&self, _: &()) -> u32 {
        0
    }
    /// Accepts the zero-sized permit report without additional state.
    fn report(
        &mut self,
        _: crate::storage::BatchSlot,
        _: u64,
        _: ReactionIndex,
        _: (),
    ) -> Result<(), ExecutionError> {
        Ok(())
    }
    /// Returns false because no deferred report requires application.
    fn applying_report(&self, _: crate::storage::BatchSlot, _: u64) -> bool {
        false
    }
    /// Reports that no deferred maintenance work remains.
    fn step(&mut self) -> Result<EffectStep, ExecutionError> {
        Ok(EffectStep::Idle)
    }
    /// Direct operations leave no submissions to cancel.
    fn cancel_pending(&mut self) -> Result<EffectStep, ExecutionError> {
        Ok(EffectStep::Idle)
    }
    /// Returns false because no deferred operation can remain unresolved.
    fn any_pending(&self) -> bool {
        false
    }
    /// Returns an empty deferred summary for every reactor.
    fn unfolded_summary(&self, _: ReactorIndex) -> EffectSummary {
        EffectSummary {
            commitments: 0,
            failed: false,
            unknown: false,
        }
    }
    /// Returns false because this policy has no deferred obligations.
    fn pending(&self, _: ReactorIndex, _: ProgressBound) -> bool {
        false
    }
}
