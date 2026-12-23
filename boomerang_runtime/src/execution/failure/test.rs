//! Deterministic publication and registration interleavings for the retained signal.
//!
//! The tests publish before, during, and after prerequisite inspection and verify that registration cannot lose a wake.
//! They also verify that independent callers retain the first cause without another machine turn.
use super::*;
use crate::error::ExecutionError;
/// Verifies that a stopped owner is not required for first cause notification.
#[test]
fn a_stopped_owner_is_not_required_for_first_cause_notification() {
    let signal = DeterministicSignal::default();
    let wait = WaitHandle::new(&signal);
    assert_eq!(wait.failure(), None);
    signal.latch(ExecutionError::Platform);
    signal.latch(ExecutionError::Timing);
    assert_eq!(wait.failure(), Some(ExecutionError::Platform));
    assert!(wait.ready());
}
/// Verifies that publication before during and after registration retains a wake.
#[test]
fn publication_before_during_and_after_registration_retains_a_wake() {
    for before in [true, false] {
        let signal = DeterministicSignal::default();
        let token = signal.token();
        if before {
            signal.publish();
        }
        let registration = signal.register(token);
        if before {
            assert_eq!(registration, WaitRegistration::Ready);
        } else {
            assert_eq!(registration, WaitRegistration::Armed);
            signal.publish();
        }
        assert!(signal.take_wake());
    }
    let signal = DeterministicSignal::default();
    let old = signal.token();
    signal.publish();
    let _new = signal.token();
    assert_eq!(signal.register(old), WaitRegistration::Ready);
}
