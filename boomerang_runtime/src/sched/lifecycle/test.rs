//! Stop and failure tests while ordinary work and external obligations remain live.
//!
//! The tests saturate admission or permit resources and verify that reserved control still progresses.
//! They exercise accepted-input drain, retained invocation outcomes, explicit payload release, and final driver release.
use super::*;
use crate::{
    execution::setup::*,
    sched::{admission::*, effects::*, machine::*},
    storage::{scheduler::*, *},
    test_support::images::*,
    time::*,
};
/// Verifies that abort releases accepted payloads with every admission slot full.
#[test]
fn abort_releases_accepted_payloads_with_every_admission_slot_full() {
    let image = native();
    let options = profile();
    let mut gate = DeterministicGate::<8, 8>::new(image.reborrow(), options.epoch).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(&image).unwrap();
    let mut machine = Machine::new(
        Prepared::new(image, options, &NativeBindings, false).unwrap(),
        storage,
        NoDeferred,
    )
    .unwrap();
    let slots = inline_table::<PayloadSlot, _, 2>(2, |_| Slot::default()).unwrap();
    let mut pool = PayloadPool::new(options.epoch, slots).unwrap();
    for value in [1, 2] {
        let reservation = gate
            .reserve(boomerang_runtime_types::image::ActionIndex::new(0))
            .unwrap();
        gate.publish(
            reservation,
            NativeInput {
                action: boomerang_runtime_types::image::ActionIndex::new(0),
                capture: ClockSample {
                    epoch: options.epoch,
                    elapsed: core::time::Duration::ZERO,
                },
                payload: pool.insert(value).unwrap(),
            },
        )
        .unwrap();
    }
    machine.request_stop(StopRequest::Abort).unwrap();
    let mut released = 0;
    for _ in 0..5000 {
        match machine.advance(&mut gate).unwrap() {
            Transition::Release(p) => {
                pool.take(p).unwrap();
                released += 1;
            }
            Transition::Terminal(Terminal::Aborted) => {
                assert_eq!(released, 2);
                assert_eq!(machine.lifecycle(), LifecycleState::Stopped);
                return;
            }
            Transition::Dispatch(_) => panic!("abort must not invoke application code"),
            _ => {}
        }
    }
    panic!("abort did not finish");
}

/// Verifies that abort returns partially prepared permits without a callback.
#[cfg(feature = "deferred-effects")]
#[test]
fn abort_returns_partially_prepared_permits_without_a_callback() {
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
        for _ in 0..10000 {
            assert!(!matches!(
                machine.advance(&mut gate).unwrap(),
                Transition::Dispatch(_)
            ));
            if machine.effect_policy().any_pending() {
                break;
            }
        }
        assert!(machine.effect_policy().any_pending());
        machine.request_stop(StopRequest::Abort).unwrap();
        for _ in 0..10000 {
            if matches!(
                machine.advance(&mut gate).unwrap(),
                Transition::Terminal(Terminal::Aborted)
            ) {
                assert!(!machine.effect_policy().any_pending());
                return;
            }
        }
        panic!("partial preparation prevented abort");
    });
}

/// Verifies that graceful drain processes acknowledgments then requires driver release.
#[cfg(feature = "deferred-effects")]
#[test]
fn graceful_drain_processes_acknowledgments_then_requires_driver_release() {
    use crate::execution::invocation::{ActualInvocation, InvocationReport};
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
        let mut ticket = loop {
            if let Transition::Dispatch(ticket) = machine.advance(&mut gate).unwrap() {
                break ticket;
            }
        };
        let id = ticket.permits.submit(PermitIndex::new(0)).unwrap();
        machine
            .complete(
                ticket,
                InvocationReport {
                    actual: ActualInvocation::Body,
                    effect: OutputOutcome::Direct(DirectOutcome::Unchanged),
                    commands: &mut [],
                },
            )
            .unwrap();
        machine
            .request_stop(StopRequest::Graceful {
                delay: core::time::Duration::ZERO,
            })
            .unwrap();
        for _ in 0..10000 {
            if machine.needs_driver_release() {
                break;
            }
            machine.advance(&mut gate).unwrap();
        }
        assert!(machine.needs_driver_release());
        assert!(machine.effect_policy().any_pending());
        machine.acknowledge(id, DeferredOutcome::Committed).unwrap();
        for _ in 0..10000 {
            machine.advance(&mut gate).unwrap();
            if !machine.effect_policy().any_pending() {
                break;
            }
        }
        assert!(!machine.effect_policy().any_pending());
        assert!(machine.needs_driver_release());
        machine.driver_release(DriverRelease::Pending).unwrap();
        let mut pending = false;
        for _ in 0..1000 {
            match machine.advance(&mut gate).unwrap() {
                Transition::Pending(_) => {
                    pending = true;
                    break;
                }
                Transition::Terminal(_) => panic!("release remains pending"),
                _ => {}
            }
        }
        assert!(pending);
        machine.driver_release(DriverRelease::Complete).unwrap();
        for _ in 0..10000 {
            if matches!(
                machine.advance(&mut gate).unwrap(),
                Transition::Terminal(Terminal::Graceful)
            ) {
                assert_eq!(
                    machine
                        .direct_effects(boomerang_runtime_types::image::ReactorIndex::new(0))
                        .unwrap()
                        .commitments,
                    1
                );
                return;
            }
        }
        panic!("resolved effects did not release stop");
    });
}

/// Verifies that an idle reservation blocks automatic stop until cancellation.
#[test]
fn an_idle_reservation_blocks_automatic_stop_until_cancellation() {
    let image = native();
    let options = profile();
    let mut gate = DeterministicGate::<8, 8>::new(image.reborrow(), options.epoch).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(&image).unwrap();
    let mut machine = Machine::new(
        Prepared::new(image, options, &NativeBindings, false).unwrap(),
        storage,
        NoDeferred,
    )
    .unwrap();
    machine.set_idle_policy(IdlePolicy::StopWhenIdle).unwrap();
    let reservation = gate
        .reserve(boomerang_runtime_types::image::ActionIndex::new(0))
        .unwrap();
    for _ in 0..1000 {
        assert!(!matches!(
            machine.advance(&mut gate).unwrap(),
            Transition::Terminal(_)
        ));
    }
    gate.cancel(reservation).unwrap();
    for _ in 0..10000 {
        if matches!(
            machine.advance(&mut gate).unwrap(),
            Transition::Terminal(Terminal::Idle)
        ) {
            return;
        }
    }
    panic!("canceled reservation prevented idle stop");
}

/// Verifies that graceful stop drains input accepted before its boundary.
#[test]
fn graceful_stop_drains_input_accepted_before_its_boundary() {
    let image = native();
    let options = profile();
    let mut gate = DeterministicGate::<8, 8>::new(image.reborrow(), options.epoch).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(&image).unwrap();
    let mut machine = Machine::new(
        Prepared::new(image, options, &NativeBindings, false).unwrap(),
        storage,
        NoDeferred,
    )
    .unwrap();
    for _ in 0..10000 {
        if matches!(machine.advance(&mut gate).unwrap(), Transition::Pending(_)) {
            break;
        }
    }
    let mut pool = PayloadPool::new(
        options.epoch,
        inline_table::<PayloadSlot, _, 1>(1, |_| Slot::default()).unwrap(),
    )
    .unwrap();
    let reservation = gate
        .reserve(boomerang_runtime_types::image::ActionIndex::new(0))
        .unwrap();
    gate.publish(
        reservation,
        NativeInput {
            action: boomerang_runtime_types::image::ActionIndex::new(0),
            capture: ClockSample {
                epoch: options.epoch,
                elapsed: core::time::Duration::from_nanos(1),
            },
            payload: pool.insert(7).unwrap(),
        },
    )
    .unwrap();
    machine
        .request_stop(StopRequest::Graceful {
            delay: core::time::Duration::from_nanos(10),
        })
        .unwrap();
    let mut invoked = 0;
    let mut released = 0;
    for _ in 0..10000 {
        match machine.advance(&mut gate).unwrap() {
            Transition::Dispatch(ticket) => {
                invoked += 1;
                assert_eq!(ticket.tag().offset(), core::time::Duration::from_nanos(1));
                machine
                    .complete(
                        ticket,
                        crate::execution::invocation::InvocationReport {
                            actual: crate::execution::invocation::ActualInvocation::Body,
                            effect: OutputOutcome::NotReported,
                            commands: &mut [],
                        },
                    )
                    .unwrap();
            }
            Transition::Release(payload) => {
                assert_eq!(pool.take(payload).unwrap(), 7);
                released += 1;
            }
            Transition::Terminal(Terminal::Graceful) => {
                assert_eq!((invoked, released), (1, 1));
                return;
            }
            _ => {}
        }
    }
    panic!("accepted input prevented graceful stop");
}

/// Verifies that a preexisting machine failure reaches the independent signal.
#[test]
fn a_preexisting_machine_failure_reaches_the_independent_signal() {
    use crate::execution::failure::{DeterministicSignal, FailureSignal};
    let image = local();
    let options = profile();
    let mut gate = DeterministicGate::<8, 8>::new(image.reborrow(), options.epoch).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(&image).unwrap();
    let mut machine = Machine::new(
        Prepared::new(image, options, &Bindings, false).unwrap(),
        storage,
        NoDeferred,
    )
    .unwrap();
    let signal = DeterministicSignal::default();
    machine.fail(crate::error::ExecutionError::Platform);
    machine.advance_with_signal(&mut gate, &signal).unwrap();
    assert_eq!(
        signal.failure(),
        Some(crate::error::ExecutionError::Platform)
    );
}

/// Verifies that rejected callback report does not prevent payload cleanup.
#[test]
fn rejected_callback_report_does_not_prevent_payload_cleanup() {
    use crate::execution::invocation::{ActualInvocation, Command, InvocationReport};
    let image = native();
    let options = profile();
    let mut gate = DeterministicGate::<8, 8>::new(image.reborrow(), options.epoch).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(&image).unwrap();
    let mut machine = Machine::new(
        Prepared::new(image, options, &NativeBindings, false).unwrap(),
        storage,
        NoDeferred,
    )
    .unwrap();
    let mut pool = PayloadPool::new(
        options.epoch,
        inline_table::<PayloadSlot, _, 1>(1, |_| Slot::default()).unwrap(),
    )
    .unwrap();
    let reservation = gate
        .reserve(boomerang_runtime_types::image::ActionIndex::new(0))
        .unwrap();
    gate.publish(
        reservation,
        NativeInput {
            action: boomerang_runtime_types::image::ActionIndex::new(0),
            capture: ClockSample {
                epoch: options.epoch,
                elapsed: core::time::Duration::ZERO,
            },
            payload: pool.insert(7).unwrap(),
        },
    )
    .unwrap();
    let ticket = loop {
        if let Transition::Dispatch(ticket) = machine.advance(&mut gate).unwrap() {
            break ticket;
        }
    };
    let error = machine
        .complete(
            ticket,
            InvocationReport {
                actual: ActualInvocation::Body,
                effect: OutputOutcome::NotReported,
                commands: &mut [Some(Command::Schedule {
                    action: boomerang_runtime_types::image::ActionIndex::new(9),
                    delay: core::time::Duration::ZERO,
                    payload: None,
                })],
            },
        )
        .unwrap_err();
    machine.fail(error);
    let mut released = 0;
    for _ in 0..10000 {
        match machine.advance(&mut gate).unwrap() {
            Transition::Release(payload) => {
                pool.take(payload).unwrap();
                released += 1;
            }
            Transition::Terminal(Terminal::Failed(_)) => {
                assert_eq!(released, 1);
                return;
            }
            _ => {}
        }
    }
    panic!("rejected report prevented cleanup");
}

#[test]
fn delegated_authored_stop_yields_before_a_later_journal_command_dispatches() {
    use crate::execution::invocation::{ActualInvocation, Command, InvocationReport};
    let image = scheduling_local();
    let mut local = *image.local();
    local.capacities.work_per_turn = 1000;
    let image =
        boomerang_runtime_types::image::LocalScheduleView::new(image.enclave().reborrow(), local)
            .unwrap();
    let mut gate = AdmissionBacking::<8, 8>::new(image.reborrow(), profile().epoch).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(&image).unwrap();
    let mut machine = Machine::new(
        Prepared::new(image, profile(), &Bindings, false).unwrap(),
        storage,
        NoDeferred,
    )
    .unwrap();
    machine.delegate_lifecycle();
    let mut reported = false;
    for _ in 0..100 {
        let transition = machine.advance(&mut gate).unwrap();
        if machine.take_authored_stop().is_some() {
            assert!(
                !matches!(transition, Transition::Dispatch(_)),
                "dispatch crossed unconsumed deployment stop authority"
            );
            return;
        }
        if let Transition::Dispatch(ticket) = transition {
            assert!(!reported, "second callback preceded stop authority");
            reported = true;
            let mut commands = [
                Some(Command::Stop(StopRequest::Abort)),
                Some(Command::Schedule {
                    action: boomerang_runtime_types::image::ActionIndex::new(0),
                    delay: core::time::Duration::ZERO,
                    payload: None,
                }),
            ];
            machine
                .complete(
                    ticket,
                    InvocationReport {
                        actual: ActualInvocation::Body,
                        effect: OutputOutcome::NotReported,
                        commands: &mut commands,
                    },
                )
                .unwrap();
        }
    }
    panic!("authored stop was not handed to deployment authority");
}
