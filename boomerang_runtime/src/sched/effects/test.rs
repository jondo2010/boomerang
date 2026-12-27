//! Deferred-ledger and scoped completion tests using concrete operation permits.
//!
//! The cases exercise early acknowledgments, bounded capacity, stale identities, timeout evidence, and report transfer.
//! Maintenance tests distinguish an idle ledger from unresolved external obligations.
//! Machine cases verify that effect accounting needs no observer service.
use super::*;
use crate::{test_support::images::CAPACITIES, time::*};
use boomerang_runtime_types::image::ReactorIndex;
/// Creates a deferred-operation reservation for the selected test invocation and reactor.
fn request(sequence: u64, owner: u32) -> EffectReservation {
    EffectReservation {
        slot: crate::storage::BatchSlot::new(0),
        epoch: ExecutionEpoch(1),
        sequence,
        reactor: ReactorIndex::new(owner),
        tag: Tag::ZERO,
        quota: 1,
    }
}
/// Runs bounded permit preparation until the declared test quota is reserved.
fn prepare<const N: usize, const A: usize>(
    effects: &mut BoundedDeferred<N, A>,
    request: EffectReservation,
) -> Permits<N> {
    for _ in 0..100 {
        if let Some(permits) = effects.prepare(request).unwrap() {
            return permits;
        }
    }
    panic!("no permits");
}
/// Applies bounded deferred maintenance until no internal update remains.
fn drain<const N: usize, const A: usize>(
    effects: &mut BoundedDeferred<N, A>,
) -> std::vec::Vec<EffectUpdate> {
    let mut updates = std::vec::Vec::new();
    for _ in 0..100 {
        match effects.step().unwrap() {
            EffectStep::Resolved(update) => updates.push(update),
            EffectStep::Progress => {}
            EffectStep::Idle => return updates,
        }
    }
    panic!("effect work did not finish");
}
/// Verifies that an early acknowledgment survives until submission report.
#[test]
fn an_early_acknowledgment_survives_until_submission_report() {
    let capacities = boomerang_runtime_types::image::LocalCapacityImage {
        deferred_operations: 2,
        acknowledgments: 2,
        ..CAPACITIES
    };
    let mut effects = BoundedDeferred::<2, 2>::new(capacities, ExecutionEpoch(1)).unwrap();
    let mut permits = prepare(&mut effects, request(1, 0));
    let id = permits.submit(PermitIndex::new(0)).unwrap();
    effects.acknowledge(id, DeferredOutcome::Committed).unwrap();
    assert_eq!(
        effects.acknowledge(id, DeferredOutcome::Committed),
        Err(ExecutionError::Effect)
    );
    assert!(drain(&mut effects).is_empty());
    assert!(effects.pending(ReactorIndex::new(0), ProgressBound::ThroughTag(Tag::ZERO)));
    effects
        .report(
            crate::storage::BatchSlot::new(0),
            1,
            ReactionIndex::new(0),
            permits,
        )
        .unwrap();
    let updates = drain(&mut effects);
    assert_eq!(
        updates,
        [EffectUpdate {
            reactor: ReactorIndex::new(0),
            outcome: DeferredOutcome::Committed
        }]
    );
    assert!(!effects.pending(ReactorIndex::new(0), ProgressBound::ThroughTag(Tag::ZERO)));
    assert_eq!(
        effects.acknowledge(id, DeferredOutcome::Committed),
        Err(ExecutionError::Effect)
    );
    assert!(drain(&mut effects).is_empty());
    assert_eq!(
        effects.acknowledge(id, DeferredOutcome::Failed),
        Err(crate::error::ExecutionError::Effect)
    );
}
/// Verifies that an acknowledgment for an unused permit is a protocol failure.
#[test]
fn an_acknowledgment_for_an_unused_permit_is_a_protocol_failure() {
    let capacities = boomerang_runtime_types::image::LocalCapacityImage {
        deferred_operations: 1,
        acknowledgments: 1,
        ..CAPACITIES
    };
    let mut effects = BoundedDeferred::<1, 1>::new(capacities, ExecutionEpoch(1)).unwrap();
    let permits = prepare(&mut effects, request(1, 0));
    let id = permits.identity(PermitIndex::new(0)).unwrap();
    effects.acknowledge(id, DeferredOutcome::Committed).unwrap();
    drain(&mut effects);
    effects
        .report(
            crate::storage::BatchSlot::new(0),
            1,
            ReactionIndex::new(0),
            permits,
        )
        .unwrap();
    assert_eq!(effects.step(), Err(crate::error::ExecutionError::Effect));
}
/// Verifies that operation and acknowledgment capacity have separate failures.
#[test]
fn operation_and_acknowledgment_capacity_have_separate_failures() {
    let capacities = boomerang_runtime_types::image::LocalCapacityImage {
        deferred_operations: 2,
        acknowledgments: 1,
        ..CAPACITIES
    };
    let mut effects = BoundedDeferred::<2, 1>::new(capacities, ExecutionEpoch(1)).unwrap();
    let mut a = prepare(&mut effects, request(1, 0));
    let aid = a.submit(PermitIndex::new(0)).unwrap();
    effects
        .report(
            crate::storage::BatchSlot::new(0),
            1,
            ReactionIndex::new(0),
            a,
        )
        .unwrap();
    drain(&mut effects);
    let mut b = prepare(&mut effects, request(2, 1));
    let bid = b.submit(PermitIndex::new(0)).unwrap();
    effects
        .report(
            crate::storage::BatchSlot::new(0),
            2,
            ReactionIndex::new(0),
            b,
        )
        .unwrap();
    drain(&mut effects);
    assert!(matches!(
        (0..4).find_map(|_| effects.prepare(request(3, 0)).err()),
        Some(crate::error::ExecutionError::Capacity {
            resource: "operations"
        })
    ));
    effects
        .acknowledge(aid, DeferredOutcome::Committed)
        .unwrap();
    assert_eq!(
        effects.acknowledge(bid, DeferredOutcome::Committed),
        Err(crate::error::ExecutionError::Capacity {
            resource: "acknowledgments"
        })
    );
    let updates = drain(&mut effects);
    assert_eq!(updates.len(), 1);
    assert!(effects.pending(ReactorIndex::new(1), ProgressBound::ThroughTag(Tag::ZERO)));
    assert!(!effects.pending(ReactorIndex::new(0), ProgressBound::ThroughTag(Tag::ZERO)));
}
/// Verifies that recycling rejects old identity without losing pending work.
#[test]
fn recycling_rejects_old_identity_without_losing_pending_work() {
    let capacities = boomerang_runtime_types::image::LocalCapacityImage {
        deferred_operations: 2,
        acknowledgments: 1,
        ..CAPACITIES
    };
    let mut effects = BoundedDeferred::<2, 1>::new(capacities, ExecutionEpoch(1)).unwrap();
    let a = prepare(&mut effects, request(1, 0));
    let old = a.identity(PermitIndex::new(0)).unwrap();
    effects
        .report(
            crate::storage::BatchSlot::new(0),
            1,
            ReactionIndex::new(0),
            a,
        )
        .unwrap();
    drain(&mut effects);
    let mut b = prepare(&mut effects, request(2, 1));
    let current = b.submit(PermitIndex::new(0)).unwrap();
    effects
        .report(
            crate::storage::BatchSlot::new(0),
            2,
            ReactionIndex::new(0),
            b,
        )
        .unwrap();
    drain(&mut effects);
    assert_eq!(
        effects.acknowledge(old, DeferredOutcome::Committed),
        Err(crate::error::ExecutionError::StaleIdentity)
    );
    let mut wrong = current;
    wrong.epoch = ExecutionEpoch(9);
    assert_eq!(
        effects.acknowledge(wrong, DeferredOutcome::Committed),
        Err(crate::error::ExecutionError::StaleIdentity)
    );
    assert!(effects.pending(ReactorIndex::new(1), ProgressBound::ThroughTag(Tag::ZERO)));
}

/// Run a check after a submitted operation reaches an idle effect wait.
fn with_pending_operation(
    check: impl FnOnce(
        &mut crate::sched::machine::Machine<
            '_,
            crate::storage::scheduler::InlineSchedulerStorage<8, 8>,
            BoundedDeferred<2, 2>,
        >,
        &mut crate::sched::admission::DeterministicGate<'_, 8, 8>,
        crate::storage::OperationId,
        ProgressBound,
    ),
) {
    use crate::{
        execution::{invocation::*, setup::*},
        sched::{admission::*, machine::*, progress::*},
        storage::scheduler::*,
        test_support::images::*,
    };
    with_deferred(|image| {
        let options = ExecutionProfile {
            physical_mapping: true,
            ..profile()
        };
        let mut gate = DeterministicGate::<8, 8>::new(image.reborrow(), options.epoch).unwrap();
        let storage = InlineSchedulerStorage::<8, 8>::new(&image).unwrap();
        let effects =
            BoundedDeferred::<2, 2>::new(image.local().capacities, options.epoch).unwrap();
        let mut machine = Machine::new(
            Prepared::new(image, options, &Bindings, true).unwrap(),
            storage,
            effects,
        )
        .unwrap();
        let mut ticket = (0..2000)
            .find_map(|_| match machine.advance(&mut gate).unwrap() {
                Transition::Dispatch(i) => Some(i),
                _ => None,
            })
            .unwrap();
        let id = ticket.permits.submit(PermitIndex::new(0)).unwrap();
        let tag = ticket.tag();
        machine
            .complete(
                ticket,
                InvocationReport {
                    actual: ActualInvocation::Body,
                    effect: OutputOutcome::Pending,
                    commands: &mut [],
                },
            )
            .unwrap();
        machine
            .observe_clock(ClockSample {
                epoch: options.epoch,
                elapsed: tag.offset(),
            })
            .unwrap();
        let mut effect_wait = false;
        for _ in 0..2000 {
            if let Transition::Pending(wait) = machine.advance(&mut gate).unwrap() {
                effect_wait = wait.effects;
                break;
            }
        }
        assert!(effect_wait, "unresolved operations require an effect wait");
        let bound = ProgressBound::ThroughTag(tag);
        assert_eq!(
            machine.completion(CompletionScope::Enclave, bound),
            Completion::Pending
        );
        check(&mut machine, &mut gate, id, bound);
    });
}

/// Verifies that machine completion waits for deferred effects without an observer.
#[test]
fn machine_completion_waits_for_deferred_effects_without_an_observer() {
    use crate::sched::{machine::Transition, progress::*};
    with_pending_operation(|machine, gate, id, bound| {
        machine.acknowledge(id, DeferredOutcome::Committed).unwrap();
        for _ in 0..2000 {
            if matches!(machine.advance(gate).unwrap(), Transition::Pending(_)) {
                break;
            }
        }
        assert_eq!(
            machine.completion(CompletionScope::Enclave, bound),
            Completion::Complete
        );
        assert_eq!(
            machine
                .direct_effects(ReactorIndex::new(0))
                .unwrap()
                .commitments,
            1
        );
    });
}

/// Cancellation must settle the ledger without rewriting the cause or losing queued evidence.
#[test]
fn terminal_cleanup_settles_submissions_and_rejects_late_reports() {
    use crate::sched::{
        lifecycle::StopRequest,
        machine::{Terminal, Transition},
        progress::*,
    };
    let cause = ExecutionError::Invocation;
    for (terminal, completion) in [
        (Terminal::Aborted, Completion::Canceled(Terminal::Aborted)),
        (Terminal::Failed(cause), Completion::Failed(cause)),
    ] {
        for queued in [false, true] {
            with_pending_operation(|machine, gate, id, bound| {
                if queued {
                    machine.acknowledge(id, DeferredOutcome::Committed).unwrap();
                }
                if terminal == Terminal::Aborted {
                    machine.request_stop(StopRequest::Abort).unwrap();
                } else {
                    machine.fail(cause);
                }
                let actual = (0..2000).find_map(|_| match machine.advance(gate).unwrap() {
                    Transition::Terminal(t) => Some(t),
                    _ => None,
                });
                assert_eq!(actual, Some(terminal));
                assert!(!machine.effect_policy().any_pending());
                let outcome = if queued {
                    DeferredOutcome::Committed
                } else {
                    DeferredOutcome::Unknown
                };
                assert_eq!(machine.effect_policy().outcome(id), Ok(Some(outcome)));
                assert_eq!(
                    machine.acknowledge(id, DeferredOutcome::Committed),
                    Err(ExecutionError::StaleIdentity)
                );
                assert_eq!(
                    machine.operation_timeout(id),
                    Err(ExecutionError::StaleIdentity)
                );
                assert_eq!(
                    machine.direct_effects(ReactorIndex::new(0)),
                    Ok(EffectSummary {
                        commitments: u64::from(queued),
                        failed: false,
                        unknown: !queued,
                    })
                );
                assert_eq!(
                    machine.completion(CompletionScope::Enclave, bound),
                    completion
                );
                assert!(
                    matches!(machine.advance(gate).unwrap(), Transition::Terminal(t) if t == terminal)
                );
            });
        }
    }
}

/// Verifies that independent timeout needs no additional application event.
#[test]
fn independent_timeout_needs_no_additional_application_event() {
    let capacities = boomerang_runtime_types::image::LocalCapacityImage {
        deferred_operations: 1,
        acknowledgments: 1,
        ..CAPACITIES
    };
    let mut effects = BoundedDeferred::<1, 1>::new(capacities, ExecutionEpoch(1)).unwrap();
    let mut permits = prepare(&mut effects, request(1, 0));
    let id = permits.submit(PermitIndex::new(0)).unwrap();
    effects
        .report(
            crate::storage::BatchSlot::new(0),
            1,
            ReactionIndex::new(0),
            permits,
        )
        .unwrap();
    drain(&mut effects);
    assert_eq!(
        effects.timeout(id),
        Err(crate::error::ExecutionError::Effect)
    );
    assert_eq!(effects.outcome(id), Ok(Some(DeferredOutcome::Unknown)));
}
/// Verifies that direct only policy has no operation state.
#[test]
fn direct_only_policy_has_no_operation_state() {
    assert_eq!(core::mem::size_of::<NoDeferred>(), 0);
    assert_eq!(
        core::mem::size_of::<<NoDeferred as EffectPolicy>::Permits>(),
        0
    );
}

/// Verifies that foreign epoch permits cannot replace current report evidence.
#[test]
fn foreign_epoch_permits_remain_accountable_without_reclaiming_current_operations() {
    let capacities = boomerang_runtime_types::image::LocalCapacityImage {
        deferred_operations: 1,
        acknowledgments: 1,
        ..CAPACITIES
    };
    let mut current = BoundedDeferred::<1, 1>::new(capacities, ExecutionEpoch(1)).unwrap();
    let _original = prepare(&mut current, request(1, 0));
    let mut foreign = BoundedDeferred::<1, 1>::new(capacities, ExecutionEpoch(2)).unwrap();
    let mut foreign_request = request(1, 0);
    foreign_request.epoch = ExecutionEpoch(2);
    let replacement = prepare(&mut foreign, foreign_request);
    assert_eq!(
        current.report(
            crate::storage::BatchSlot::new(0),
            1,
            ReactionIndex::new(0),
            replacement
        ),
        Err(crate::error::ExecutionError::StaleIdentity)
    );
    assert!(current.pending(ReactorIndex::new(0), ProgressBound::ThroughTag(Tag::ZERO)));
    assert!(current.applying_report(crate::storage::BatchSlot::new(0), 1));
    assert_eq!(
        current.step(),
        Err(crate::error::ExecutionError::StaleIdentity)
    );
    assert!(current.applying_report(crate::storage::BatchSlot::new(0), 1));
    assert!(current.pending(ReactorIndex::new(0), ProgressBound::ThroughTag(Tag::ZERO)));
}

/// Verifies that terminal evidence retains known and unknown outcomes without an owner turn.
#[test]
fn terminal_evidence_retains_known_and_unknown_outcomes_without_an_owner_turn() {
    let capacities = boomerang_runtime_types::image::LocalCapacityImage {
        deferred_operations: 2,
        acknowledgments: 1,
        ..CAPACITIES
    };
    let mut effects = BoundedDeferred::<2, 1>::new(capacities, ExecutionEpoch(1)).unwrap();
    let mut a = prepare(&mut effects, request(1, 0));
    let aid = a.submit(PermitIndex::new(0)).unwrap();
    effects
        .report(
            crate::storage::BatchSlot::new(0),
            1,
            ReactionIndex::new(0),
            a,
        )
        .unwrap();
    drain(&mut effects);
    let mut b = prepare(&mut effects, request(2, 1));
    let bid = b.submit(PermitIndex::new(0)).unwrap();
    effects
        .report(
            crate::storage::BatchSlot::new(0),
            2,
            ReactionIndex::new(0),
            b,
        )
        .unwrap();
    drain(&mut effects);
    effects
        .acknowledge(aid, DeferredOutcome::Committed)
        .unwrap();
    assert_eq!(
        effects.timeout(bid),
        Err(crate::error::ExecutionError::Effect)
    );
    assert_eq!(
        effects.unfolded_summary(ReactorIndex::new(0)),
        EffectSummary {
            commitments: 1,
            failed: false,
            unknown: false
        }
    );
    assert!(effects.unfolded_summary(ReactorIndex::new(1)).unknown);
    assert_eq!(effects.timeout(aid), Ok(()));
    assert_eq!(effects.outcome(aid), Ok(Some(DeferredOutcome::Committed)));
}

/// Keeps unresolved device obligations distinct from internal maintenance and resolved outcomes.
#[test]
fn an_idle_effect_ledger_can_still_have_pending_operations() {
    let capacities = LocalCapacityImage {
        deferred_operations: 1,
        acknowledgments: 1,
        ..CAPACITIES
    };
    let mut effects = BoundedDeferred::<1, 1>::new(capacities, ExecutionEpoch(1)).unwrap();
    assert_eq!(effects.step(), Ok(EffectStep::Idle));
    let mut permits = prepare(&mut effects, request(1, 0));
    let operation = permits.submit(PermitIndex::new(0)).unwrap();
    effects
        .report(
            crate::storage::BatchSlot::new(0),
            1,
            ReactionIndex::new(0),
            permits,
        )
        .unwrap();
    assert_eq!(effects.step(), Ok(EffectStep::Progress));
    assert!(drain(&mut effects).is_empty());
    assert!(effects.any_pending());
    assert_eq!(effects.step(), Ok(EffectStep::Idle));

    effects
        .acknowledge(operation, DeferredOutcome::Committed)
        .unwrap();
    assert_eq!(effects.step(), Ok(EffectStep::Progress));
    assert_eq!(
        effects.step(),
        Ok(EffectStep::Resolved(EffectUpdate {
            reactor: ReactorIndex::new(0),
            outcome: DeferredOutcome::Committed,
        })),
    );
    assert!(!effects.any_pending());
    assert!(drain(&mut effects).is_empty());
}

/// Out-of-order permit returns occupy distinct lanes until bounded maintenance consumes them.
#[test]
fn batch_permit_returns_preserve_both_sequences_and_early_acknowledgments() {
    use crate::storage::BatchSlot;
    let mut capacities = CAPACITIES;
    capacities.active_invocations = 2;
    capacities.deferred_operations = 2;
    capacities.acknowledgments = 2;
    let mut effects = BoundedDeferred::<2, 2, 2>::new(capacities, ExecutionEpoch(1)).unwrap();
    let first = request(1, 0);
    let second = EffectReservation {
        sequence: 2,
        slot: BatchSlot::new(1),
        ..first
    };
    let mut prepare = |request| {
        (0..8)
            .find_map(|_| effects.prepare(request).unwrap())
            .unwrap()
    };
    let first_permits = prepare(first);
    let mut second_permits = prepare(second);
    let operation = second_permits.submit(PermitIndex::new(0)).unwrap();
    effects
        .acknowledge(operation, DeferredOutcome::Committed)
        .unwrap();
    effects
        .report(
            second.slot,
            second.sequence,
            ReactionIndex::new(0),
            second_permits,
        )
        .unwrap();
    effects
        .report(
            first.slot,
            first.sequence,
            ReactionIndex::new(0),
            first_permits,
        )
        .unwrap();
    assert!(effects.applying_report(first.slot, first.sequence));
    assert!(effects.applying_report(second.slot, second.sequence));
    let mut commitments = 0;
    for _ in 0..32 {
        if matches!(
            effects.step().unwrap(),
            EffectStep::Resolved(EffectUpdate {
                outcome: DeferredOutcome::Committed,
                ..
            })
        ) {
            commitments += 1;
        }
    }
    assert_eq!(commitments, 1);
    assert!(!effects.any_pending());
    assert!(!effects.applying_report(first.slot, first.sequence));
    assert!(!effects.applying_report(second.slot, second.sequence));
}

/// The delivery adapter receives exactly one report on resolution or worker loss.
#[test]
fn worker_exit_without_resolution_faults_only_the_reserved_operation() {
    let capacities = LocalCapacityImage {
        deferred_operations: 1,
        acknowledgments: 1,
        ..CAPACITIES
    };
    for outcome in [Some(DeferredOutcome::Committed), None] {
        let mut effects = BoundedDeferred::<1, 1>::new(capacities, ExecutionEpoch(1)).unwrap();
        let mut permits = prepare(&mut effects, request(1, 0));
        let handle = permits
            .submit_with(PermitIndex::new(0), |id, actual| {
                effects.acknowledge(id, actual).unwrap()
            })
            .unwrap();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                if let Some(actual) = outcome {
                    handle.resolve(actual);
                }
            });
        });
        let owner = ReactorIndex::new(0);
        assert_eq!(effects.unfolded_summary(owner).commitments, 0);
        assert!(drain(&mut effects).is_empty());
        effects
            .report(
                crate::storage::BatchSlot::new(0),
                1,
                ReactionIndex::new(0),
                permits,
            )
            .unwrap();
        assert_eq!(
            effects.unfolded_summary(owner).commitments,
            u64::from(outcome.is_some())
        );
        assert_eq!(
            drain(&mut effects),
            [EffectUpdate {
                reactor: ReactorIndex::new(0),
                outcome: outcome.unwrap_or(DeferredOutcome::Unknown)
            }]
        );
        assert!(!effects.any_pending());
    }
}

/// A repeated abort between settlement and terminal publication cannot reopen the ledger.
#[test]
fn repeated_abort_keeps_settled_operations_closed() {
    use crate::sched::{
        lifecycle::StopRequest,
        machine::{Terminal, Transition},
    };
    with_pending_operation(|machine, gate, id, _| {
        machine.request_stop(StopRequest::Abort).unwrap();
        for _ in 0..2000 {
            if !machine.effect_policy().any_pending() {
                break;
            }
            machine.advance(gate).unwrap();
        }
        assert!(!machine.effect_policy().any_pending());
        machine.request_stop(StopRequest::Abort).unwrap();
        machine.advance(gate).unwrap();
        assert_eq!(
            machine.acknowledge(id, DeferredOutcome::Committed),
            Err(ExecutionError::StaleIdentity)
        );
        assert!((0..2000).any(|_| matches!(
            machine.advance(gate).unwrap(),
            Transition::Terminal(Terminal::Aborted)
        )));
    });
}
