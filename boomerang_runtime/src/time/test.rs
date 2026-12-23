//! Boundary tests for executable tag arithmetic and inclusive proof bounds.
//!
//! The tests distinguish zero-delay microsteps from positive-delay offsets and whole-time finality.
//! They exercise pure portable arithmetic without a platform clock.
use super::*;
/// Verifies that zero delay uses a checked microstep.
#[test]
fn zero_delay_uses_a_checked_microstep() {
    assert!(Tag::new(Duration::from_nanos(7), u64::MAX)
        .checked_delay(Duration::ZERO)
        .is_err());
}
/// Verifies that a time bound includes the last microstep.
#[test]
fn a_time_bound_includes_the_last_microstep() {
    let t = Duration::from_nanos(7);
    assert!(ProgressBound::ThroughTime(t) > ProgressBound::ThroughTag(Tag::new(t, u64::MAX)));
}
/// Verifies that successors and overflow preserve order.
#[test]
fn successors_and_overflow_preserve_order() {
    let t = Tag::new(Duration::from_nanos(7), 9);
    assert_eq!(
        t.checked_delay(Duration::from_nanos(2)).unwrap(),
        Tag::new(Duration::from_nanos(9), 0)
    );
    assert_eq!(
        Tag::new(Duration::ZERO, u64::MAX)
            .shutdown_successor()
            .unwrap(),
        Tag::new(Duration::from_nanos(1), 0)
    );
    assert!(Tag::new(Duration::MAX, u64::MAX)
        .shutdown_successor()
        .is_err());
    assert_eq!(
        Tag::new(Duration::ZERO, 0).checked_after(t).unwrap(),
        Tag::new(Duration::from_nanos(7), 10)
    );
}
