//! Stop policy and bounded shutdown state owned by the local machine.
//!
//! Before the first transition, the caller selects keep-alive or automatic idle termination.
//! An idle machine can still admit future work; idle alone is not a terminal result.
//! A stop request uses reserved control state, so event or payload saturation cannot prevent its admission.
//! The machine executes the stages defined here through the same bounded transition interface as ordinary work.
//!
//! Graceful stop first assigns a checked stop boundary and closes fresh admission.
//! It drains admitted work before that boundary, cancels later work, and injects declared shutdown reactions.
//! It then waits for applicable deferred operations and the binding's declared driver-release contract.
//! Abort takes precedence over graceful stop and cancels queued work without invoking shutdown callbacks.
//! Issued invocation tickets remain accountable until their actual outcome or cancellation report returns.
//!
//! Failure and abort release scheduler-owned values without undoing external commitments.
//! The internal stage cursor makes admission cleanup, payload release, shutdown injection, and terminal publication resumable.
//!
//! Startup, reset, and shutdown reactions remain ordinary compiled reactions with declared triggers and scopes.
//! Lifecycle control queues eligible shutdown invocations instead of directly calling reactor code.
//! Stopping an Enclave affects its local collection of reactor instances; it is not a simulator communication-step request.
//! A simulation integration that stops at a communication time still requires its own clock, source, and observation protocol.
//! Canonical table continuations retain owning TinyMap key iterators.
//! Exhaustion completes traversal without retaining a table borrow.
//! Shutdown declaration iterators borrow immutable slices for the image lifetime.

use crate::{storage::AdmissionSlot, time::Tag};
use boomerang_runtime_types::image::{
    ActionIndex, LifecycleReactionImage, PortIndex, ReactionIndex, ReactorIndex, RouteIndex,
    ScopeIndex,
};
use core::time::Duration;
use tinymap::Keys;

#[cfg(test)]
mod test;

/// Whether a stable idle interval keeps the execution available or requests graceful termination.
///
/// The caller configures this policy before the first machine transition.
/// Automatic termination additionally checks reservations, effects, and shared admission state; an empty queue alone is insufficient.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum IdlePolicy {
    /// Retain admission and platform wakes for later work.
    #[default]
    KeepAlive,
    /// Close fresh admission after a stable shared completion check.
    StopWhenIdle,
}

/// The machine's current control classification, read without advancing scheduler work.
///
/// `Idle` still permits future input.
/// `Failed` retains the first cause but does not claim that all payload cleanup or issued invocation accounting has already completed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LifecycleState {
    /// Setup succeeded. No transition has run.
    Ready,
    /// Application work follows ordinary eligibility rules.
    Running,
    /// No local invocation can execute immediately.
    Idle,
    /// Authorized stop policy controls remaining work.
    Draining,
    /// Graceful, idle, or abort processing ended.
    Stopped,
    /// The first failure is retained.
    Failed,
}

/// A stop request admitted through control state independent of ordinary resource saturation.
///
/// The machine assigns graceful stop tags against execution, clock, and committed-progress evidence.
/// Repeated graceful requests keep the earlier boundary; abort takes precedence over either request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopRequest {
    /// Drain ordinary work before the effective tag and execute shutdown reactions there.
    Graceful {
        /// Delay from the checked request tag.
        delay: Duration,
    },
    /// Cancel local work without shutdown reactions or physical rollback.
    Abort,
}

impl StopRequest {
    /// Coalesces requests before the worker assigns the effective stop boundary.
    pub(crate) fn merge(self, other: Self) -> Self {
        match (self, other) {
            (Self::Abort, _) | (_, Self::Abort) => Self::Abort,
            (Self::Graceful { delay: first }, Self::Graceful { delay: second }) => Self::Graceful {
                delay: first.min(second),
            },
        }
    }
}

/// Progress of the binding's final graceful device-release contract.
///
/// The driver queries this after logical shutdown work and reports it to the machine.
/// A pending result leaves the lifecycle waiting for a platform wake; failure enters retained effect-failure accounting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriverRelease {
    /// All declared release obligations finished.
    Complete,
    /// A retained platform wake will report further progress.
    Pending,
    /// Driver release failed or timed out.
    Failed,
}

/// The machine's internal resumable shutdown program.
///
/// Each stage retains a position across accounting turns so cleanup cannot drain an entire domain in one unbounded step.
/// Ordinary work resumes only for eligible admitted input or injected shutdown reactions; finality publishes under the admission gate.
#[derive(Clone)]
pub(crate) enum ShutdownStage<'i> {
    /// Execute ordinary work or the injected shutdown reactions.
    Normal,
    /// Drain eligible accepted input or cancel one ingress slot.
    Admissions(
        #[doc = "Remaining admission keys; `None` starts a scan under the gate."]
        Option<Keys<AdmissionSlot>>,
    ),
    /// Release one canceled queued event.
    Events,
    /// Release one current action value.
    Actions(#[doc = "Remaining action values to release."] Keys<ActionIndex>),
    /// Release one current port value.
    Ports(#[doc = "Remaining port values to release."] Keys<PortIndex>),
    /// Release canceled commands and any event held by modal maintenance.
    Commands,
    /// Clear one ready reaction before shutdown injection.
    Reactions(#[doc = "Remaining reaction rows to clear."] Keys<ReactionIndex>),
    /// Insert one globally declared shutdown reaction.
    Global(#[doc = "Remaining global shutdown declarations."] ShutdownEntries<'i>),
    /// Insert one shutdown reaction from an active scope.
    Scopes {
        /// Remaining scope rows, including the current scope.
        scopes: Keys<ScopeIndex>,
        /// Remaining shutdown declarations in the current scope.
        entries: ShutdownEntries<'i>,
    },
    /// Wait for submitted operations and declared driver release.
    Wait,
    /// Publish terminal progress for one reactor under the admission gate.
    Finality(#[doc = "Remaining reactor rows for terminal publication."] Keys<ReactorIndex>),
    /// Seal each logical outbound endpoint after all shutdown publishers finish.
    RouteFinality(Keys<RouteIndex>),
    /// Retain inbound route obligations until every source seals its endpoint.
    RouteSettlement(Keys<RouteIndex>),
    /// Return the stable terminal result without further cleanup.
    Done,
}

/// Remaining immutable shutdown declarations copied from the borrowed image.
pub(crate) type ShutdownEntries<'i> =
    core::iter::Copied<core::slice::Iter<'i, LifecycleReactionImage>>;

/// Control and cursor state retained directly by the machine owner.
///
/// The pending request needs no event or payload slot.
/// Its candidate tag, effective stop tag, and shutdown stage let control progress while ordinary storage is full.
pub(crate) struct Lifecycle<'i> {
    /// Observable lifecycle state for this execution.
    pub state: LifecycleState,
    /// Hosted control owns stop selection and receives authored requests.
    pub delegated: bool,
    /// Return control after tag cleanup before entering the next queued event.
    pub yield_after_tag: bool,
    /// Next authored request after preceding journal commands.
    pub authored: Option<StopRequest>,
    /// Selected policy for a stable interval without application work.
    pub idle: IdlePolicy,
    /// A live input can precede the next queued timer.
    pub producers: bool,
    /// Reserved stop request awaiting assignment under the admission gate.
    pub pending: Option<StopRequest>,
    /// Earliest effective graceful-stop tag after checked assignment.
    pub stop: Option<Tag>,
    /// Only an application timeout admits ordinary work at the boundary.
    pub inclusive: bool,
    /// Automatic idle termination owns the current stop request.
    pub idle_stop: bool,
    /// Remaining reactor bounds and the candidate stop tag.
    pub assign: Option<(Keys<ReactorIndex>, Tag)>,
    /// Bounded inbound-route proof before graceful cleanup; producer revisions invalidate it.
    pub drain_routes: Option<(Keys<RouteIndex>, u64)>,
    /// Abort takes precedence over graceful shutdown work.
    pub abort: bool,
    /// Next bounded shutdown or cancellation operation.
    pub stage: ShutdownStage<'i>,
    /// Declared shutdown reactions have been inserted into canonical work.
    pub shutdown_started: bool,
    /// The binding confirmed all declared driver-release obligations.
    pub driver_released: bool,
}

impl Lifecycle<'_> {
    /// Explicit and coordinated stops exclude work at their boundary.
    pub fn excludes(&self, tag: Tag) -> bool {
        self.stop
            .is_some_and(|end| tag > end || (tag == end && !self.inclusive))
    }

    /// Creates ready lifecycle state with the declared driver-release obligation.
    pub fn new(release_required: bool) -> Self {
        Self {
            state: LifecycleState::Ready,
            delegated: false,
            yield_after_tag: false,
            authored: None,
            idle: IdlePolicy::KeepAlive,
            producers: false,
            pending: None,
            stop: None,
            inclusive: false,
            idle_stop: false,
            assign: None,
            drain_routes: None,
            abort: false,
            stage: ShutdownStage::Normal,
            shutdown_started: false,
            driver_released: !release_required,
        }
    }
}
