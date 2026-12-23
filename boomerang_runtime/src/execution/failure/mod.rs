//! First-cause failure retention and notification evidence outside machine turns.
//!
//! A platform can publish a failure or wake even when the machine cannot make another transition.
//! [`FailureSignal`](crate::execution::failure::FailureSignal) separates that evidence from the event queue, invocation journal, and device records.
//! Failure retention preserves the first cause; notification consumption never clears that cause.
//!
//! The wait protocol captures a [`WakeToken`](crate::execution::failure::WakeToken) before inspecting prerequisites.
//! It then registers with that captured token after the inspection.
//! If publication occurs between inspection and registration, registration returns `Ready` instead of allowing a lost wake.
//! A concurrent platform adapter must serialize registration with publication to preserve this guarantee.
//!
//! [`DeterministicSignal`](crate::execution::failure::DeterministicSignal) supplies cooperative state for deterministic execution.
//! It coalesces wake publications but stores no subscriber and performs no blocking wait.
//! [`WaitHandle`](crate::execution::failure::WaitHandle) retains the token for an independent caller that checks failure and readiness before registration.
//!
//! The publications observed here can originate from input arrival, device acknowledgment, clock advancement, or control changes.
//! They request another prerequisite check; they are not logical action deliveries or synthetic reaction triggers.
//! That separation lets an idle reactor partition remain wakeable without inserting dummy events.

use crate::error::ExecutionError;
use core::cell::Cell;

#[cfg(test)]
mod test;

/// A snapshot of a signal's notification revision before prerequisite inspection.
///
/// Registration compares it with the current revision to detect publication during that inspection.
/// The token identifies notification history, not an event tag or an application completion bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WakeToken(#[doc = "Monotonic platform notification revision."] u64);

impl WakeToken {
    /// Creates a platform notification revision.
    pub const fn new(revision: u64) -> Self {
        Self(revision)
    }
    /// Returns the platform revision.
    pub const fn revision(self) -> u64 {
        self.0
    }
}

/// Whether a caller can enter its platform wait after checking prerequisites.
///
/// `Ready` requests another check because failure or a publication is already visible.
/// `Armed` permits the caller's platform-specific wait protocol; it does not itself block a thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitRegistration {
    /// A publication or terminal failure already requires another check.
    Ready,
    /// No visible publication requires an immediate recheck; waiting follows the platform registration contract.
    Armed,
}

/// The platform boundary for retained first failure and lost-wake prevention.
///
/// Callers capture a token, inspect work or failure prerequisites, then register using that token.
/// A concurrent implementation serializes publication and registration so a publication cannot disappear between those operations.
/// Notification consumption clears only pending wake state; it never clears retained failure.
/// Implementations retain wakes across registration. They require no machine ownership.
pub trait FailureSignal {
    /// Retains the first cause and wakes affected consumers.
    fn latch(&self, error: ExecutionError);
    /// Reads the first terminal cause without a scheduler turn.
    /// A concurrent implementation orders this read with cause publication.
    fn failure(&self) -> Option<ExecutionError>;
    /// Reads the current notification revision before checking prerequisites.
    fn token(&self) -> WakeToken;
    /// Publishes a retained wake after input, effect, clock, or control changes.
    fn publish(&self);
    /// Serializes the revision check with registration and wake publication.
    fn register(&self, observed: WakeToken) -> WaitRegistration;
    /// Consumes one retained wake. Repeated publications coalesce.
    fn take_wake(&self) -> bool;
}

/// Forward signal operations to a caller-owned platform signal, including trait objects.
impl<F: FailureSignal + ?Sized> FailureSignal for &F {
    fn latch(&self, error: ExecutionError) {
        F::latch(self, error);
    }
    fn failure(&self) -> Option<ExecutionError> {
        F::failure(self)
    }
    fn token(&self) -> WakeToken {
        F::token(self)
    }
    fn publish(&self) {
        F::publish(self);
    }
    fn register(&self, observed: WakeToken) -> WaitRegistration {
        F::register(self, observed)
    }
    fn take_wake(&self) -> bool {
        F::take_wake(self)
    }
}

/// A reference signal for cooperative execution on one serialized thread.
///
/// It retains a first cause and coalesced notification state without a machine turn.
/// It stores no subscriber or blocking wait primitive; `Armed` reports a condition for the surrounding platform protocol.
#[derive(Default)]
pub struct DeterministicSignal {
    /// First failure cause published in this execution domain.
    cause: Cell<Option<ExecutionError>>,
    /// Monotonic notification revision retained across wait registration.
    revision: Cell<u64>,
    /// At least one publication awaits a consumer recheck.
    pending: Cell<bool>,
}

impl FailureSignal for DeterministicSignal {
    /// Retains the first failure cause and publishes a wake.
    fn latch(&self, error: ExecutionError) {
        if self.cause.get().is_none() {
            self.cause.set(Some(error));
        }
        self.publish();
    }
    /// Reads the retained first cause without a machine turn.
    fn failure(&self) -> Option<ExecutionError> {
        self.cause.get()
    }
    /// Reads the monotonic notification revision before prerequisite inspection.
    fn token(&self) -> WakeToken {
        WakeToken(self.revision.get())
    }
    /// Advances the notification revision and retains a coalesced wake.
    fn publish(&self) {
        if let Some(next) = self.revision.get().checked_add(1) {
            self.revision.set(next);
        } else if self.cause.get().is_none() {
            self.cause.set(Some(ExecutionError::GenerationExhausted));
        }
        self.pending.set(true);
    }
    /// Arms a wait only if no publication or failure requires a recheck.
    fn register(&self, observed: WakeToken) -> WaitRegistration {
        if observed != self.token() || self.pending.get() || self.failure().is_some() {
            WaitRegistration::Ready
        } else {
            WaitRegistration::Armed
        }
    }
    /// Consumes one retained wake and reports whether a publication occurred.
    fn take_wake(&self) -> bool {
        self.pending.replace(false)
    }
}

/// A borrowed signal view with the notification token captured before prerequisite inspection.
///
/// Independent callers can read failure even after the machine stops receiving turns.
/// After inspecting their prerequisites, callers use [`Self::register`] to apply the signal's complete retained-wake check.
pub struct WaitHandle<'a, F: FailureSignal> {
    /// Platform signal that retains notifications independently of machine turns.
    signal: &'a F,
    /// Notification revision captured before prerequisite inspection.
    observed: WakeToken,
}

impl<'a, F: FailureSignal> WaitHandle<'a, F> {
    /// Captures the notification revision before prerequisite inspection.
    pub fn new(signal: &'a F) -> Self {
        Self {
            signal,
            observed: signal.token(),
        }
    }
    /// Reads an independently latched failure.
    pub fn failure(&self) -> Option<ExecutionError> {
        self.signal.failure()
    }
    /// Checks for a first failure or a changed revision since handle construction.
    ///
    /// This fast readiness query does not perform registration.
    /// [`Self::register`] also checks any retained pending wake, including a wake already pending when this handle was created.
    pub fn ready(&self) -> bool {
        self.failure().is_some() || self.signal.token() != self.observed
    }
    /// Checks and registers through the platform's serialization contract.
    pub fn register(&self) -> WaitRegistration {
        self.signal.register(self.observed)
    }
}
