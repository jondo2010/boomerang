//! Callback-entry tests for physical release and start-deadline selection.
//!
//! The tests exercise equality, replacement, skip, failure, and invalid clock evidence through the real timing interface.
//! Callback traces distinguish planned work from the body or handler that actually ran.
use super::*;
use crate::execution::invocation::{ActualInvocation, Invocation};
use crate::sched::effects::{DirectOutcome, OutputOutcome};
use crate::{test_support::images::*, time::*};
use core::time::Duration;
/// Scripted test clock with one fixed success or failure result.
struct Sample(
    #[doc = "Fixed clock sample or explicit clock failure."] Result<ClockSample, ExecutionError>,
);
impl Clock for Sample {
    /// Returns the fixed clock result, including a scripted failure.
    fn sample(&mut self) -> Result<ClockSample, ExecutionError> {
        self.0
    }
}
/// Creates a test invocation ticket at the requested logical tag.
fn ticket(tag: Tag) -> Invocation {
    Invocation {
        origin: crate::execution::invocation::InvocationOrigin::new("enclave"),
        slot: crate::storage::BatchSlot::new(0),
        generation: 1,
        permits: (),
        epoch: profile().epoch,
        sequence: 1,
        reaction: ReactionIndex::new(0),
        tag,
    }
}
/// Verifies that deadline equality selects body and a miss replaces it.
#[test]
fn deadline_equality_selects_body_and_a_miss_replaces_it() {
    with_timed(
        DeadlineMissImage::Handler(ReactionIndex::new(1)),
        true,
        |image| {
            for (millis, expected) in [
                (11, ReactionIndex::new(0)),
                (12, ReactionIndex::new(0)),
                (13, ReactionIndex::new(1)),
            ] {
                let mut calls = std::vec::Vec::new();
                let mut clock = Sample(Ok(ClockSample {
                    epoch: profile().epoch,
                    elapsed: Duration::from_millis(millis),
                }));
                let result = invoke(
                    &mut ticket(Tag::new(Duration::from_millis(10), 0)),
                    &image,
                    crate::execution::setup::ExecutionProfile {
                        physical_mapping: true,
                        ..profile()
                    },
                    &mut TimingState::default(),
                    &mut clock,
                    |reaction, _| {
                        calls.push(reaction);
                        CallbackOutcome {
                            effect: OutputOutcome::Direct(DirectOutcome::Committed),
                            failed: false,
                        }
                    },
                )
                .unwrap();
                assert_eq!(calls, [expected]);
                assert!(matches!(
                    result,
                    InvocationResult::Completed {
                        effect: OutputOutcome::Direct(DirectOutcome::Committed),
                        ..
                    }
                ));
            }
        },
    );
}
/// Verifies that physical release prevents callback execution.
#[test]
fn physical_release_prevents_callback_execution() {
    with_timed(DeadlineMissImage::Skip, true, |image| {
        let sample = ClockSample {
            epoch: profile().epoch,
            elapsed: Duration::from_millis(9),
        };
        let result = invoke(
            &mut ticket(Tag::new(Duration::from_millis(10), 0)),
            &image,
            crate::execution::setup::ExecutionProfile {
                physical_mapping: true,
                ..profile()
            },
            &mut TimingState::default(),
            &mut Sample(Ok(sample)),
            |_, _| panic!("effect before release"),
        )
        .unwrap();
        assert!(matches!(result,InvocationResult::Wait(w) if w.elapsed==Duration::from_millis(10)));
    });
}
/// Verifies that miss policies and timing failures never fall through.
#[test]
fn miss_policies_and_timing_failures_never_fall_through() {
    for miss in [
        DeadlineMissImage::Skip,
        DeadlineMissImage::ExecuteLate,
        DeadlineMissImage::Fault,
    ] {
        with_timed(miss, false, |image| {
            let mut called = false;
            let mut clock = Sample(Ok(ClockSample {
                epoch: profile().epoch,
                elapsed: Duration::from_millis(13),
            }));
            let result = invoke(
                &mut ticket(Tag::new(Duration::from_millis(10), 0)),
                &image,
                crate::execution::setup::ExecutionProfile {
                    physical_mapping: true,
                    allow_execute_late: true,
                    ..profile()
                },
                &mut TimingState::default(),
                &mut clock,
                |_, _| {
                    called = true;
                    CallbackOutcome::unit()
                },
            );
            assert_eq!(called, miss == DeadlineMissImage::ExecuteLate);
            match miss {
                DeadlineMissImage::Skip => assert!(matches!(
                    result,
                    Ok(InvocationResult::Completed {
                        actual: ActualInvocation::Skipped,
                        ..
                    })
                )),
                DeadlineMissImage::Fault => {
                    assert!(matches!(result, Err(ExecutionError::Deadline { .. })))
                }
                _ => assert!(result.is_ok()),
            }
        });
    }
    with_timed(
        DeadlineMissImage::Handler(ReactionIndex::new(1)),
        true,
        |image| {
            for sample in [
                Err(ExecutionError::Platform),
                Ok(ClockSample {
                    epoch: ExecutionEpoch(99),
                    elapsed: Duration::ZERO,
                }),
                Ok(ClockSample {
                    epoch: profile().epoch,
                    elapsed: Duration::from_millis(8),
                }),
            ] {
                let mut state = TimingState::default();
                state
                    .observe(
                        ClockSample {
                            epoch: profile().epoch,
                            elapsed: Duration::from_millis(9),
                        },
                        profile().epoch,
                    )
                    .unwrap();
                assert!(matches!(
                    invoke(
                        &mut ticket(Tag::new(Duration::MAX, 0)),
                        &image,
                        crate::execution::setup::ExecutionProfile {
                            physical_mapping: true,
                            ..profile()
                        },
                        &mut state,
                        &mut Sample(sample),
                        |_, _| panic!("unknown timing invokes no callback")
                    ),
                    Err(ExecutionError::Timing)
                ));
            }
            assert!(matches!(
                invoke(
                    &mut ticket(Tag::new(Duration::MAX, 0)),
                    &image,
                    crate::execution::setup::ExecutionProfile {
                        physical_mapping: true,
                        ..profile()
                    },
                    &mut TimingState::default(),
                    &mut Sample(Ok(ClockSample {
                        epoch: profile().epoch,
                        elapsed: Duration::MAX
                    })),
                    |_, _| panic!("overflow invokes no callback")
                ),
                Err(ExecutionError::Timing)
            ));
        },
    );
}
/// Verifies that logical execution omits clock and handler failure has no fallback.
#[test]
fn logical_execution_omits_clock_and_handler_failure_has_no_fallback() {
    let image = local();
    assert!(matches!(
        invoke(
            &mut ticket(Tag::ZERO),
            &image,
            profile(),
            &mut TimingState::default(),
            &mut Sample(Err(ExecutionError::Platform)),
            |_, _| CallbackOutcome::unit()
        ),
        Ok(InvocationResult::Completed {
            actual: ActualInvocation::Body,
            ..
        })
    ));
    with_timed(
        DeadlineMissImage::Handler(ReactionIndex::new(1)),
        true,
        |image| {
            let mut calls = 0;
            let result = invoke(
                &mut ticket(Tag::new(Duration::from_millis(10), 0)),
                &image,
                crate::execution::setup::ExecutionProfile {
                    physical_mapping: true,
                    ..profile()
                },
                &mut TimingState::default(),
                &mut Sample(Ok(ClockSample {
                    epoch: profile().epoch,
                    elapsed: Duration::from_millis(13),
                })),
                |r, _| {
                    calls += 1;
                    assert_eq!(r, ReactionIndex::new(1));
                    CallbackOutcome {
                        effect: OutputOutcome::Direct(DirectOutcome::Committed),
                        failed: true,
                    }
                },
            )
            .unwrap();
            assert_eq!(calls, 1);
            assert!(matches!(
                result,
                InvocationResult::Completed {
                    actual: ActualInvocation::HandlerFailed(_),
                    effect: OutputOutcome::Direct(DirectOutcome::Committed)
                }
            ));
        },
    );
}

/// Verifies that an on time body has no completion budget check.
#[test]
fn an_on_time_body_has_no_completion_budget_check() {
    with_timed(DeadlineMissImage::Skip, true, |image| {
        let sample = ClockSample {
            epoch: profile().epoch,
            elapsed: Duration::from_millis(12),
        };
        let after = core::cell::Cell::new(sample.elapsed);
        let result = invoke(
            &mut ticket(Tag::new(Duration::from_millis(10), 0)),
            &image,
            crate::execution::setup::ExecutionProfile {
                physical_mapping: true,
                ..profile()
            },
            &mut TimingState::default(),
            &mut Sample(Ok(sample)),
            |_, _| {
                after.set(Duration::from_millis(99));
                CallbackOutcome {
                    effect: OutputOutcome::Direct(DirectOutcome::Unchanged),
                    failed: false,
                }
            },
        )
        .unwrap();
        assert_eq!(after.get(), Duration::from_millis(99));
        assert!(matches!(
            result,
            InvocationResult::Completed {
                actual: ActualInvocation::Body,
                effect: OutputOutcome::Direct(DirectOutcome::Unchanged)
            }
        ));
    });
}

/// Verifies that an unused physical handler does not pace a pure body.
#[test]
fn an_unused_physical_handler_does_not_pace_a_pure_body() {
    with_timed_effects(
        DeadlineMissImage::Handler(ReactionIndex::new(1)),
        false,
        true,
        |image| {
            let mut called = false;
            let result = invoke(
                &mut ticket(Tag::new(Duration::from_millis(10), 0)),
                &image,
                crate::execution::setup::ExecutionProfile {
                    physical_mapping: true,
                    ..profile()
                },
                &mut TimingState::default(),
                &mut Sample(Ok(ClockSample {
                    epoch: profile().epoch,
                    elapsed: Duration::from_millis(9),
                })),
                |r, _| {
                    assert_eq!(r, ReactionIndex::new(0));
                    called = true;
                    CallbackOutcome::unit()
                },
            )
            .unwrap();
            assert!(called);
            assert!(matches!(
                result,
                InvocationResult::Completed {
                    actual: ActualInvocation::Body,
                    ..
                }
            ));
        },
    );
}
