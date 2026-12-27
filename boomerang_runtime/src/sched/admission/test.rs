//! Native admission tests over concrete bounded gate state.
//!
//! The cases verify reservation capacity, stale identities, image matching, and reserve-before-publication accounting.
//! Rejected operations must preserve both producer ownership and existing reservations.
use super::*;
use crate::execution::invocation::{ActualInvocation, InvocationReport};
use crate::sched::effects::{NoDeferred, OutputOutcome};
use crate::storage::scheduler::InlineSchedulerStorage;
use crate::{
    execution::setup::Prepared,
    sched::{machine::*, progress::*},
    storage::*,
    test_support::images::*,
    time::*,
};
use core::time::Duration;
/// Verifies that reserved timestamp remains accounted until actual execution.
#[test]
fn reserved_timestamp_remains_accounted_until_actual_execution() {
    let prepared = Prepared::new(
        native(),
        crate::execution::setup::ExecutionProfile {
            physical_mapping: true,
            ..profile()
        },
        &NativeBindings,
        false,
    )
    .unwrap();
    let mut gate =
        DeterministicGate::<8, 8>::new(prepared.image().reborrow(), prepared.profile().epoch)
            .unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(prepared.image()).unwrap();
    let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
    let reservation = gate
        .reserve(boomerang_runtime_types::image::ActionIndex::new(0))
        .unwrap();
    let sample = ClockSample {
        epoch: ExecutionEpoch(1),
        elapsed: Duration::from_nanos(7),
    };
    machine.observe_clock(sample).unwrap();
    for _ in 0..1000 {
        if matches!(machine.advance(&mut gate).unwrap(), Transition::Pending(_)) {
            break;
        }
    }
    let bound = ProgressBound::ThroughTag(Tag::new(sample.elapsed, 0));
    assert_eq!(
        machine.completion(CompletionScope::Enclave, bound),
        Completion::Pending
    );
    let slots = inline_table::<PayloadSlot, _, 1>(1, |_| Slot::default()).unwrap();
    let mut pool = PayloadPool::new(ExecutionEpoch(1), slots).unwrap();
    gate.publish(
        reservation,
        NativeInput {
            action: boomerang_runtime_types::image::ActionIndex::new(0),
            capture: sample,
            payload: pool.insert(17).unwrap(),
        },
    )
    .unwrap();
    let ticket = (0..1000)
        .find_map(|_| match machine.advance(&mut gate).unwrap() {
            Transition::Dispatch(i) => Some(i),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        machine.completion(CompletionScope::Enclave, bound),
        Completion::Pending
    );
    assert_eq!(
        *pool
            .get(
                machine
                    .action_value(boomerang_runtime_types::image::ActionIndex::new(0))
                    .unwrap()
            )
            .unwrap(),
        17
    );
    machine
        .complete(
            ticket,
            InvocationReport {
                actual: ActualInvocation::Body,
                effect: OutputOutcome::NotReported,
                commands: &mut [],
            },
        )
        .unwrap();
    for _ in 0..1000 {
        match machine.advance(&mut gate).unwrap() {
            Transition::Release(p) => assert_eq!(pool.take(p), Ok(17)),
            Transition::Pending(_) => break,
            _ => {}
        }
    }
    assert_eq!(
        machine.completion(CompletionScope::Enclave, bound),
        Completion::Complete
    );
    assert_eq!(
        machine.completion(
            CompletionScope::Enclave,
            ProgressBound::ThroughTime(sample.elapsed)
        ),
        Completion::Pending
    );
    machine
        .observe_clock(ClockSample {
            elapsed: Duration::from_nanos(8),
            ..sample
        })
        .unwrap();
    for _ in 0..1000 {
        if matches!(machine.advance(&mut gate).unwrap(), Transition::Pending(_)) {
            break;
        }
    }
    assert_eq!(
        machine.completion(
            CompletionScope::Enclave,
            ProgressBound::ThroughTime(sample.elapsed)
        ),
        Completion::Complete
    );
}
/// Verifies that capacity and stale cancellation preserve existing reservations.
#[test]
fn capacity_and_stale_cancellation_preserve_existing_reservations() {
    let mut gate = DeterministicGate::<2, 1>::new(native(), ExecutionEpoch(1)).unwrap();
    let action = boomerang_runtime_types::image::ActionIndex::new(0);
    let first = gate.reserve(action).unwrap();
    let second = gate.reserve(action).unwrap();
    assert_eq!(
        gate.reserve(action),
        Err(crate::error::AdmissionError::Capacity)
    );
    gate.cancel(first).unwrap();
    assert_eq!(
        gate.cancel(first),
        Err(crate::error::AdmissionError::StaleIdentity)
    );
    gate.cancel(second).unwrap();
}

/// A worker claim retains capacity until canonical machine work owns the record.
#[test]
fn claimed_input_keeps_its_admission_obligation() {
    let mut gate = DeterministicGate::<2, 1>::new(native(), ExecutionEpoch(1)).unwrap();
    let action = boomerang_runtime_types::image::ActionIndex::new(0);
    let reservation = gate.reserve(action).unwrap();
    let mut pool = PayloadPool::new(
        ExecutionEpoch(1),
        inline_table::<PayloadSlot, _, 1>(1, |_| Slot::default()).unwrap(),
    )
    .unwrap();
    gate.publish(
        reservation,
        NativeInput {
            action,
            capture: ClockSample {
                epoch: ExecutionEpoch(1),
                elapsed: Duration::from_nanos(7),
            },
            payload: pool.insert(17).unwrap(),
        },
    )
    .unwrap();
    let payload = gate.with(|state| {
        let (_, _, _, payload) = state.take(reservation.id.slot).unwrap().unwrap();
        assert_eq!(*state.outstanding, 1, "claim must retain the obligation");
        payload
    });
    assert_eq!(pool.take(payload), Ok(17));
    gate.reserve(action).unwrap();
    assert_eq!(gate.reserve(action), Err(AdmissionError::Capacity));
    gate.with(|state| state.retire(reservation).unwrap());
    let reused = gate.reserve(action).unwrap();
    assert_eq!(reused.id.slot, reservation.id.slot);
    assert_ne!(reused, reservation);
}

/// Verifies that a gate with different companion capacities is rejected.
#[test]
fn a_gate_with_different_companion_capacities_is_rejected() {
    let original = native();

    let mut companion = *original.local();
    companion.capacities.admissions = 0;
    let gate_view = LocalScheduleView::new(original.enclave().reborrow(), companion).unwrap();
    for (view, epoch) in [
        (gate_view.shared(), profile().epoch),
        (original.shared(), ExecutionEpoch(2)),
    ] {
        let prepared = Prepared::new(original.shared(), profile(), &NativeBindings, false).unwrap();
        let mut gate = DeterministicGate::<8, 8>::new(view, epoch).unwrap();
        let storage = InlineSchedulerStorage::<8, 8>::new(prepared.image()).unwrap();
        let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
        assert!(matches!(
            machine.advance(&mut gate),
            Err(ExecutionError::Invocation)
        ));
    }
}

/// A later complete-time bound cannot hide overflow at an earlier reactor.
#[test]
fn stop_assignment_applies_reactor_bounds_in_order() {
    let time = Duration::from_nanos(7);
    let last = ProgressBound::ThroughTag(Tag::new(time, u64::MAX));
    let whole = ProgressBound::ThroughTime(time);
    let next = Tag::new(Duration::from_nanos(8), 0);
    for (bounds, expected) in [
        ([last, whole], Err(ExecutionError::Timing)),
        ([whole, last], Ok(next)),
    ] {
        let mut gate = DeterministicGate::<8, 8>::new(two_native(), profile().epoch).unwrap();
        gate.with(|state| {
            for (index, bound) in (0u32..).zip(bounds) {
                state.publish_bound(ReactorIndex::new(index), bound);
            }
            assert_eq!(state.stop_after_published(Tag::ZERO), expected);
            assert_eq!(state.stop_after_published(next), Ok(next));
        });
    }
}

/// A removed or restored record must change selection without losing other indexed obligations.
#[test]
fn mixed_transitions_preserve_all_three_minima() {
    let mut backing = DeterministicGate::<17, 1>::new(
        {
            let image = native();
            let mut local = *image.local();
            local.capacities.admissions = 17;
            boomerang_runtime_types::image::LocalScheduleView::new(
                image.enclave().reborrow(),
                local,
            )
            .unwrap()
        },
        ExecutionEpoch(1),
    )
    .unwrap();
    let action = ActionIndex::new(0);
    let target = AdmissionTarget::Action(action);
    for _ in 0..17 {
        backing.reserve(action).unwrap();
    }
    let mut pool = PayloadPool::new(
        ExecutionEpoch(1),
        inline_table::<PayloadSlot, _, 18>(18, |_| Slot::default()).unwrap(),
    )
    .unwrap();
    backing.with(|state| {
        let staged = || {
            Some(AcceptedState::Staged {
                target,
                tag: Tag::ZERO,
            })
        };
        let first = AdmissionSlot::new(0);
        let second = AdmissionSlot::new(1);
        state.replace(second, staged());
        state.replace(first, staged());
        state.replace(
            first,
            Some(AcceptedState::Claimed {
                target,
                tag: Tag::ZERO,
            }),
        );
        assert_eq!(state.first_staged(), Some((Tag::ZERO, second)));
        assert_eq!(state.first_tagged(), Some((Tag::ZERO, first)));
        state.replace(first, staged());
        assert_eq!(state.first_staged(), Some((Tag::ZERO, first)));
    });
    let mut seed = 73u32;
    for _ in 0..4096 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let slot = AdmissionSlot::new(seed % 17);
        let tag = Tag::new(Duration::from_nanos(u64::from(seed % 11)), 0);
        backing.with(|state| {
            let next = match (seed >> 16) % 4 {
                0 => AcceptedState::Reserved {
                    action,
                    floor: None,
                },
                1 => AcceptedState::Staged { target, tag },
                2 => AcceptedState::Claimed { target, tag },
                _ => AcceptedState::Accepted {
                    target,
                    tag,
                    payload: pool.insert(7u32).unwrap(),
                },
            };
            if let Some(AcceptedState::Accepted { payload, .. }) = state.replace(slot, Some(next)) {
                assert_eq!(pool.take(payload), Ok(7));
            }
            // An independent linear oracle checks arbitrary heap removal and both repair directions.
            let mut tagged: Option<(Tag, AdmissionSlot)> = None;
            let mut staged: Option<(Tag, AdmissionSlot)> = None;
            let mut accepted: Option<(Tag, AdmissionSlot)> = None;
            for (slot, entry) in state.slots.iter() {
                let (tag, ready, handled) = match entry.state {
                    Some(AcceptedState::Staged { tag, .. }) => (tag, true, false),
                    Some(AcceptedState::Claimed { tag, .. }) => (tag, false, false),
                    Some(AcceptedState::Accepted { tag, .. }) => (tag, false, true),
                    _ => continue,
                };
                tagged = Some(tagged.map_or((tag, slot), |old| old.min((tag, slot))));
                if ready {
                    staged = Some(staged.map_or((tag, slot), |old| old.min((tag, slot))));
                }
                if handled {
                    accepted = Some(accepted.map_or((tag, slot), |old| old.min((tag, slot))));
                }
            }
            assert_eq!(state.first_tagged(), tagged);
            assert_eq!(state.first_staged(), staged);
            assert_eq!(state.first_accepted(), accepted);
        });
    }
}

/// A final generation retires one slot without hiding another reusable slot.
#[test]
fn exhausted_slots_never_reenter_the_free_list() {
    let mut backing = DeterministicGate::<2, 1>::new(native(), ExecutionEpoch(1)).unwrap();
    let action = ActionIndex::new(0);
    let first = backing.reserve(action).unwrap();
    backing.with(|state| {
        state.slots[first.id.slot].generation = u64::MAX;
        state.discard(first.id.slot).unwrap();
    });
    let second = backing.reserve(action).unwrap();
    assert_ne!(first.id.slot, second.id.slot);
    assert_eq!(
        backing.reserve(action),
        Err(AdmissionError::GenerationExhausted)
    );
    backing.cancel(second).unwrap();
    let reused = backing.reserve(action).unwrap();
    assert_eq!(reused.id.slot, second.id.slot);
    backing.cancel(reused).unwrap();
    backing.with(|state| {
        *state.revision = u64::MAX;
    });
    assert_eq!(
        backing.reserve(action),
        Err(AdmissionError::GenerationExhausted)
    );
    backing.with(|state| {
        *state.revision = 0;
    });
    assert_eq!(backing.reserve(action).unwrap().id.slot, second.id.slot);
}

#[cfg(feature = "hosted-storage")]
#[test]
fn live_growth_preserves_tokens_and_closure() {
    let mut gate = LiveGate::new(native(), ExecutionEpoch(1)).unwrap();
    let action = ActionIndex::new(0);
    let mut reservations = std::vec::Vec::new();
    for _ in 0..129 {
        gate.ensure_free().unwrap();
        reservations.push(gate.reserve(action).unwrap());
    }
    assert_eq!(gate.outstanding(), 129);
    let old = reservations.remove(0);
    gate.cancel(old).unwrap();
    let replacement = gate.reserve(action).unwrap();
    assert_eq!(gate.cancel(old), Err(AdmissionError::StaleIdentity));
    gate.close_external().unwrap();
    assert_eq!(gate.reserve(action), Err(AdmissionError::Closed));
    gate.cancel(replacement).unwrap();
    for token in reservations {
        gate.cancel(token).unwrap();
    }
    assert_eq!(gate.outstanding(), 0);
}
