//! Physical-release and start-deadline decisions immediately before callback entry.
//!
//! The machine selects an ordinary reaction before this layer sees its invocation ticket.
//! [`invoke`](crate::execution::timing::invoke) applies the declared start-deadline policy to select the body, a replacement handler, a skip, or failure.
//! It then checks the selected callback's physical-release rule before callback entry.
//! A deadline miss uses a strict comparison: equality is on time.
//! The handler replaces the body; it never runs as a fallback after a body attempt.
//!
//! A wait result carries the required physical threshold.
//! The caller retains the same ticket and retries after the platform reaches that threshold.
//! [`TimingState`](crate::execution::timing::TimingState) retains accepted samples for this execution and rejects a foreign epoch or clock regression.
//! This layer reads the clock for native pacing, the original reaction's physical effects, or its start deadline.
//!
//! This module reports callback entry and its actual outcome, not callback execution duration.
//! It does not impose an execution-time budget after entry.
//! The binding retains the separate command journal for later machine completion.
//!
//! A reaction's logical tag identifies model time, while its profile defines any mapping to a physical or selected platform clock.
//! Pure logical reactions can run ahead without a native pacing wait.
//! Declared physical effects retain their release requirements, and a start deadline measures callback entry rather than simulated model-step completion.

use super::{
    invocation::CallbackOutcome,
    setup::{ExecutionProfile, Pacing},
};
use crate::{
    error::ExecutionError,
    execution::invocation::{ActualInvocation, Invocation},
    sched::effects::OutputOutcome,
    time::{ClockSample, ExecutionEpoch},
};
use boomerang_runtime_types::image::*;
use core::time::Duration;

#[cfg(test)]
mod test;

/// The physical clock boundary used by native pacing, physical effects, and start deadlines.
///
/// The platform maps elapsed values into the execution's logical-offset origin.
/// Sampling returns immediately; [`TimingState`] separately rejects a foreign epoch or regression.
pub trait Clock {
    /// Reads the selected monotonic timeline without a wait.
    fn sample(&mut self) -> Result<ClockSample, ExecutionError>;
}

/// Accepted physical samples for one execution's callback-entry decisions.
///
/// The driver retains one instance across ticket retries.
/// Rejected samples leave the previous accepted sample intact, so a regression cannot replace valid timing evidence.
#[derive(Default)]
pub struct TimingState {
    /// Most recent accepted monotonic clock sample.
    last: Option<ClockSample>,
}

impl TimingState {
    /// Validates a sample against the execution epoch and last accepted elapsed value.
    ///
    /// Equal elapsed values remain valid.
    /// A foreign epoch or lower elapsed value returns `Timing` without changing retained evidence.
    pub fn observe(
        &mut self,
        sample: ClockSample,
        epoch: ExecutionEpoch,
    ) -> Result<(), ExecutionError> {
        if sample.epoch != epoch
            || self
                .last
                .is_some_and(|previous| sample.elapsed < previous.elapsed)
        {
            return Err(ExecutionError::Timing);
        }
        self.last = Some(sample);
        Ok(())
    }
    /// Returns the last accepted platform sample.
    pub fn last_sample(&self) -> Option<ClockSample> {
        self.last
    }
}

/// The start-selection result for a ticket that remains owned by the caller.
///
/// A physical wait leaves the ticket unexecuted for a later retry.
/// `Completed` supplies the actual callback or skip classification that the driver returns to machine completion.
#[derive(Debug)]
pub enum InvocationResult {
    /// Physical time has not released the invocation.
    Wait(#[doc = "Required physical release threshold, not an observed sample."] ClockSample),
    /// One body, one handler, or a skip produced this actual result.
    Completed {
        /// Actual callback or skip classification.
        actual: ActualInvocation,
        /// Known driver result, including commitments before callback failure.
        effect: OutputOutcome,
    },
}

/// Selects and invokes at most one callback after release and start-deadline checks.
///
/// The ticket keeps its ordinary reaction identity; a declared handler replaces only the callback selected for this attempt.
/// A strict deadline miss requires elapsed time greater than the threshold; equality selects the ordinary body.
/// Wait retains caller ownership of the ticket; skip and fault policies invoke no callback.
///
/// Clock errors and invalid samples return `Timing`; a foreign ticket epoch returns `StaleIdentity`.
/// Selection errors occur before callback entry.
/// A completed callback supplies [`CallbackOutcome`], while its binding retains the separate bounded command journal.
pub fn invoke<P>(
    invocation: &mut Invocation<P>,
    image: &LocalScheduleView<'_>,
    profile: ExecutionProfile,
    state: &mut TimingState,
    clock: &mut impl Clock,
    callback: impl FnOnce(ReactionIndex, &mut Invocation<P>) -> CallbackOutcome,
) -> Result<InvocationResult, ExecutionError> {
    if invocation.epoch() != profile.epoch {
        return Err(ExecutionError::StaleIdentity);
    }
    invoke_at(
        invocation.reaction(),
        invocation.tag(),
        image,
        profile,
        state,
        clock,
        |selected| callback(selected, invocation),
    )
}

/// Selects release and deadline behavior for a machine-owned invocation identity.
pub(crate) fn invoke_at(
    reaction: ReactionIndex,
    tag: crate::time::Tag,
    image: &LocalScheduleView<'_>,
    profile: ExecutionProfile,
    state: &mut TimingState,
    clock: &mut impl Clock,
    callback: impl FnOnce(ReactionIndex) -> CallbackOutcome,
) -> Result<InvocationResult, ExecutionError> {
    let policies = image.local().reactions;
    let policy = policies.get(reaction).ok_or(ExecutionError::Invocation)?;
    let needs_release =
        profile.pacing == Pacing::Native || image.enclave().reactions()[reaction].external_effect();
    let mut selected = reaction;
    if needs_release || policy.deadline.is_some() {
        if !profile.physical_mapping {
            return Err(ExecutionError::Timing);
        }
        let sample = clock.sample().map_err(|_| ExecutionError::Timing)?;
        state.observe(sample, profile.epoch)?;
        let threshold = policy
            .deadline
            .map(|deadline| {
                tag.offset()
                    .checked_add(Duration::from_nanos(deadline.relative_nanos))
                    .ok_or(ExecutionError::Timing)
            })
            .transpose()?;
        if threshold.is_some_and(|latest| sample.elapsed > latest) {
            match policy.deadline.unwrap().on_miss {
                DeadlineMissImage::Handler(handler) => selected = handler,
                DeadlineMissImage::Skip => {
                    return Ok(InvocationResult::Completed {
                        actual: ActualInvocation::Skipped,
                        effect: OutputOutcome::NotReported,
                    })
                }
                DeadlineMissImage::ExecuteLate if profile.allow_execute_late => {}
                DeadlineMissImage::Fault => return Err(ExecutionError::Deadline { reaction }),
                _ => return Err(ExecutionError::Invocation),
            }
        }
        let release = profile.pacing == Pacing::Native
            || image.enclave().reactions()[selected].external_effect();
        if release && sample.elapsed < tag.offset() {
            return Ok(InvocationResult::Wait(ClockSample {
                epoch: profile.epoch,
                elapsed: tag.offset(),
            }));
        }
    }
    let outcome = callback(selected);
    let actual = match (selected == reaction, outcome.failed) {
        (true, false) => ActualInvocation::Body,
        (true, true) => ActualInvocation::Failed,
        (false, false) => ActualInvocation::Handler(selected),
        (false, true) => ActualInvocation::HandlerFailed(selected),
    };
    Ok(InvocationResult::Completed {
        actual,
        effect: outcome.effect,
    })
}
