//! Behavioral coverage for batch eligibility, return ownership, and canonical import.
use super::*;
use crate::{
    execution::setup::Prepared,
    sched::{admission::DeterministicGate, effects::NoDeferred},
    storage::scheduler::InlineSchedulerStorage,
    test_support::images::*,
};
use boomerang_runtime_types::image::*;
use tinymap::{SliceRange, TinyMapRef};

/// Supplies independent roots with configurable callback levels and reactor ownership.
fn fixture(run: impl FnOnce(LocalScheduleView<'_>), same_reactor: bool, later: bool) {
    let base = two_native();
    let reactions = [
        REACTIONS[0].clone(),
        ReactionImage::new(
            ReactorIndex::new(u32::from(!same_reactor)),
            ScopeIndex::new(u32::from(!same_reactor)),
            u32::from(later),
            BindingSlotIndex::new(1),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
        ),
    ];
    let descendants = [ScopeIndex::new(0), ScopeIndex::new(1)];
    let bounds = StorageBounds::new(2, 1, 2, 0, 0, 0);
    let image = EnclaveImageView::new(EnclaveImage {
        reactions: TinyMapRef::from_slice(&reactions),
        actions: TinyMapRef::from_slice(&ACTIONS),
        reactors: base.enclave().reactors(),
        scopes: base.enclave().scopes(),
        scope_descendants: &descendants,
        storage_bounds: &bounds,
        ..IMAGE.clone()
    })
    .unwrap();
    let policies = [POLICY, POLICY];
    let ranges = [SliceRange::new(0, 1), SliceRange::new(1, 1)];
    let dependants = [
        ReactorIndex::new(0),
        ReactorIndex::new(u32::from(!same_reactor)),
    ];
    let image = LocalScheduleView::new(
        image,
        LocalScheduleImage {
            reactions: TinyMapRef::from_slice(&policies),
            reaction_dependants: TinyMapRef::from_slice(&ranges),
            dependants: &dependants,
            capacities: LocalCapacityImage {
                active_invocations: 2,
                ..CAPACITIES
            },
            ..LOCAL
        },
    )
    .unwrap();
    run(image);
}

/// Marks both callbacks ready after startup bookkeeping, without adding an alternate selector.
fn machine(
    image: LocalScheduleView<'_>,
) -> Machine<'_, InlineSchedulerStorage<8, 8, 2>, NoDeferred> {
    let prepared = Prepared::new(image.reborrow(), profile(), &Bindings, false).unwrap();
    let storage = InlineSchedulerStorage::new(prepared.image()).unwrap();
    let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
    machine.phase = Phase::Work;
    machine.modal = None;
    machine.current = Some(Tag::ZERO);
    machine.set_batch_width(2).unwrap();
    for key in image.enclave().reactions().keys() {
        machine.storage.parts().reactions[key].ready = true;
        machine.selection.insert(key, &image);
    }
    machine
}

fn dispatch(
    machine: &mut Machine<'_, InlineSchedulerStorage<8, 8, 2>, NoDeferred>,
) -> Invocation<()> {
    (0..128)
        .find_map(|_| match machine.advance_work().unwrap() {
            Transition::Dispatch(ticket) => Some(ticket),
            _ => None,
        })
        .expect("expected dispatch")
}

fn returned(invocation: Invocation<()>, effect: OutputOutcome) -> Returned<()> {
    Returned {
        invocation,
        actual: ActualInvocation::Body,
        effect,
        error: None,
    }
}

#[cfg(feature = "diagnostics")]
#[test]
fn callback_records_match_dispatch_when_workers_return_in_reverse_order() {
    use crate::diagnostics::{Diagnostics, Event};
    use core::cell::Cell;
    use std::vec::Vec;
    std::thread_local! { static LOG:Cell<Vec<(&'static str,u64,ReactionIndex)>>=const{Cell::new(Vec::new())}; }
    fixture(
        |image| {
            let mut machine = machine(image);
            machine.diagnostics = Diagnostics::new(1, |_, _, _, event| {
                if let Event::Invocation {
                    phase,
                    sequence,
                    reaction,
                    ..
                } = event
                {
                    LOG.with(|log| {
                        let mut rows = log.take();
                        rows.push((phase, sequence, reaction));
                        log.set(rows);
                    });
                }
            });
            let first = dispatch(&mut machine);
            let second = dispatch(&mut machine);
            let a = machine.trace_ticket(&first);
            let b = machine.trace_ticket(&second);
            b.record("return");
            machine
                .record_return(returned(second, OutputOutcome::NotReported))
                .unwrap();
            a.record("return");
            machine
                .record_return(returned(first, OutputOutcome::NotReported))
                .unwrap();
            let log = LOG.with(Cell::take);
            assert_eq!(log.len(), 4);
            assert_ne!(log[0].1, log[1].1);
            for (issued, returned) in log[..2].iter().zip(log[2..].iter().rev()) {
                assert_eq!(issued.0, "dispatch");
                assert_eq!(*returned, ("return", issued.1, issued.2));
            }
        },
        false,
        false,
    );
}

#[test]
fn independent_returns_wait_for_dispatch_order_and_hold_progress() {
    fixture(
        |image| {
            let mut machine = machine(image.reborrow());
            let first = dispatch(&mut machine);
            let second = dispatch(&mut machine);
            assert_ne!(first.slot(), second.slot());
            assert_eq!(machine.active_invocations(), 2);
            let later = machine
                .record_return(returned(
                    second,
                    OutputOutcome::Direct(DirectOutcome::Committed),
                ))
                .unwrap();
            assert_eq!(
                machine
                    .direct_effects(ReactorIndex::new(1))
                    .unwrap()
                    .commitments,
                1
            );
            assert_eq!(
                machine.import_report(&later, &mut []).unwrap(),
                ImportStatus::Waiting
            );
            let mut gate = DeterministicGate::<2, 8>::new(image, profile().epoch).unwrap();
            for _ in 0..256 {
                machine.advance(&mut gate).unwrap();
            }
            assert!(!machine.storage.reactor_values()[ReactorIndex::new(1)]
                .finality
                .is_some_and(|bound| bound.covers(Tag::ZERO)));
            let earlier = machine
                .record_return(returned(first, OutputOutcome::NotReported))
                .unwrap();
            assert_eq!(
                machine.import_report(&earlier, &mut []).unwrap(),
                ImportStatus::Accepted
            );
            assert!(matches!(
                machine.import_report(&earlier, &mut []),
                Err(ExecutionError::StaleIdentity)
            ));
            for _ in 0..4 {
                machine.advance_work().unwrap();
            }
            assert_eq!(machine.active_invocations(), 1);
            assert_eq!(
                machine.import_report(&later, &mut []).unwrap(),
                ImportStatus::Accepted
            );
            for _ in 0..4 {
                machine.advance_work().unwrap();
            }
            assert_eq!(machine.active_invocations(), 0);
        },
        false,
        false,
    );
}

#[test]
fn reactor_ownership_and_dependency_levels_end_filling() {
    for (same_reactor, later) in [(true, false), (false, true)] {
        fixture(
            |image| {
                let mut machine = machine(image.reborrow());
                let first = dispatch(&mut machine);
                for _ in 0..16 {
                    assert!(!matches!(
                        machine.advance_work().unwrap(),
                        Transition::Dispatch(_)
                    ));
                }
                assert_eq!(machine.active_invocations(), 1);
                machine
                    .complete(
                        first,
                        InvocationReport {
                            actual: ActualInvocation::Body,
                            effect: OutputOutcome::NotReported,
                            commands: &mut [],
                        },
                    )
                    .unwrap();
                assert_eq!(dispatch(&mut machine).reaction(), ReactionIndex::new(1));
            },
            same_reactor,
            later,
        );
    }
}

#[test]
fn rejected_identity_returns_ticket_and_failure_keeps_peer_commitment() {
    fixture(
        |image| {
            let mut machine = machine(image.reborrow());
            let first = dispatch(&mut machine);
            let mut second = dispatch(&mut machine);
            let origin = second.origin;
            second.origin = InvocationOrigin::new("foreign-enclave");
            let rejected = machine
                .record_return(returned(
                    second,
                    OutputOutcome::Direct(DirectOutcome::Committed),
                ))
                .unwrap_err();
            assert_eq!(rejected.error, ExecutionError::StaleIdentity);
            assert_eq!(machine.active_invocations(), 2);
            let mut second = rejected.item.invocation;
            second.origin = origin;
            let generation = second.generation;
            second.generation += 1;
            let rejected = machine
                .record_return(returned(
                    second,
                    OutputOutcome::Direct(DirectOutcome::Committed),
                ))
                .unwrap_err();
            assert_eq!(rejected.error, ExecutionError::StaleIdentity);
            assert_eq!(machine.active_invocations(), 2);
            let mut second = rejected.item.invocation;
            second.generation = generation;
            machine
                .record_return(Returned {
                    invocation: first,
                    actual: ActualInvocation::Failed,
                    effect: OutputOutcome::NotReported,
                    error: None,
                })
                .unwrap();
            machine
                .record_return(returned(
                    second,
                    OutputOutcome::Direct(DirectOutcome::Committed),
                ))
                .unwrap();
            assert_eq!(
                machine
                    .direct_effects(ReactorIndex::new(1))
                    .unwrap()
                    .commitments,
                1
            );
            assert_eq!(machine.active_invocations(), 2);
        },
        false,
        false,
    );
}

/// The portable batch adapter fills two lanes before it invokes either callback.
#[test]
fn sequential_batch_driver_preserves_non_send_state_and_dispatch_order() {
    use crate::execution::{
        driver::{BatchDriver, Bindings as DriverBindings, DriverStep, ExecutionPolicy, NoClock},
        failure::DeterministicSignal,
        invocation::CallbackOutcome,
    };
    use crate::sched::lifecycle::DriverRelease;
    struct Trace {
        // Rc deliberately prevents this binding from satisfying Send.
        count: std::rc::Rc<core::cell::Cell<usize>>,
        seen: [Option<ReactionIndex>; 2],
        commands: [Option<Command>; 0],
    }
    impl DriverBindings<()> for Trace {
        fn invoke<S: SchedulerStorage, E: EffectPolicy<Permits = ()>>(
            &mut self,
            selected: ReactionIndex,
            _: crate::execution::driver::CallbackAccess<'_, ()>,
            machine: &Machine<'_, S, E>,
        ) -> CallbackOutcome {
            assert_eq!(machine.active_invocations(), 2);
            let count = self.count.get();
            self.seen[count] = Some(selected);
            self.count.set(count + 1);
            CallbackOutcome::unit()
        }
        fn commands(&mut self) -> &mut [Option<Command>] {
            &mut self.commands
        }
        fn release(&mut self, _: crate::storage::PayloadHandle) {
            panic!("unexpected payload");
        }
        fn release_driver(&mut self) -> DriverRelease {
            DriverRelease::Complete
        }
    }
    fixture(
        |image| {
            let mut machine = machine(image.reborrow());
            let mut gate = DeterministicGate::<2, 8>::new(image, profile().epoch).unwrap();
            let signal = DeterministicSignal::default();
            let count = std::rc::Rc::new(core::cell::Cell::new(0));
            let mut trace = Trace {
                count,
                seen: [None; 2],
                commands: [],
            };
            let mut driver = BatchDriver::<_, (), 2, 4>::new(NoClock, 2).unwrap();
            for _ in 0..1024 {
                assert!(!matches!(
                    driver
                        .step(&mut machine, &mut gate, &signal, &mut trace)
                        .unwrap(),
                    DriverStep::Terminal(Terminal::Failed(_))
                ));
                if trace.count.get() == 2 && machine.active_invocations() == 0 {
                    break;
                }
            }
            assert_eq!(
                trace.seen,
                [Some(ReactionIndex::new(0)), Some(ReactionIndex::new(1))]
            );
            assert_eq!(machine.active_invocations(), 0);
        },
        false,
        false,
    );
}

/// An abort waits for every issued ticket before it destroys retained tag values.
#[test]
fn abort_retains_all_live_lanes_until_actual_returns() {
    use crate::sched::lifecycle::StopRequest;
    fixture(
        |image| {
            let mut machine = machine(image.reborrow());
            let first = dispatch(&mut machine);
            let second = dispatch(&mut machine);
            let mut gate = DeterministicGate::<2, 8>::new(image, profile().epoch).unwrap();
            machine.request_stop(StopRequest::Abort).unwrap();
            for _ in 0..32 {
                assert!(!matches!(
                    machine.advance(&mut gate).unwrap(),
                    Transition::Terminal(_)
                ));
            }
            assert_eq!(machine.active_invocations(), 2);
            machine.cancel_invocation(first).unwrap();
            for _ in 0..32 {
                assert!(!matches!(
                    machine.advance(&mut gate).unwrap(),
                    Transition::Terminal(_)
                ));
            }
            machine
                .record_return(returned(
                    second,
                    OutputOutcome::Direct(DirectOutcome::Committed),
                ))
                .unwrap();
            for _ in 0..1024 {
                if matches!(machine.advance(&mut gate).unwrap(), Transition::Terminal(_)) {
                    break;
                }
            }
            assert_eq!(machine.active_invocations(), 0);
            assert_eq!(
                machine
                    .direct_effects(ReactorIndex::new(1))
                    .unwrap()
                    .commitments,
                1
            );
        },
        false,
        false,
    );
}

/// Reused lanes reject a preceding generation without consuming the new ticket.
#[test]
fn reused_lane_rejects_stale_return_and_report_keys() {
    fixture(
        |image| {
            let mut machine = machine(image);
            let ticket = dispatch(&mut machine);
            machine.seal_batch();
            let key = machine
                .record_return(returned(ticket, OutputOutcome::NotReported))
                .unwrap();
            machine.import_report(&key, &mut []).unwrap();
            machine.advance_work().unwrap();
            let mut next = dispatch(&mut machine);
            assert!(matches!(
                machine.import_report(&key, &mut []),
                Err(ExecutionError::StaleIdentity)
            ));
            let generation = next.generation;
            next.generation = key.generation;
            let rejected = machine
                .record_return(returned(next, OutputOutcome::NotReported))
                .unwrap_err();
            assert_eq!(rejected.error, ExecutionError::StaleIdentity);
            let mut next = rejected.item.invocation;
            next.generation = generation;
            assert!(machine
                .record_return(returned(next, OutputOutcome::NotReported))
                .is_ok());
        },
        false,
        false,
    );
}

/// Journals retain ownership while callback return order differs from logical command order.
#[test]
fn nonempty_journals_import_in_dispatch_order() {
    use crate::sched::lifecycle::StopRequest;
    fixture(
        |image| {
            let mut machine = machine(image);
            let first = dispatch(&mut machine);
            let second = dispatch(&mut machine);
            let earlier = StopRequest::Graceful {
                delay: Duration::from_nanos(2),
            };
            let later = StopRequest::Graceful {
                delay: Duration::from_nanos(1),
            };
            let mut first_commands = [Some(Command::Stop(earlier))];
            let mut second_commands = [Some(Command::Stop(later))];
            let second = machine
                .record_return(returned(second, OutputOutcome::NotReported))
                .unwrap();
            assert_eq!(
                machine
                    .import_report(&second, &mut second_commands)
                    .unwrap(),
                ImportStatus::Waiting
            );
            assert!(second_commands[0].is_some());
            let first = machine
                .record_return(returned(first, OutputOutcome::NotReported))
                .unwrap();
            assert_eq!(
                machine.import_report(&first, &mut first_commands).unwrap(),
                ImportStatus::Accepted
            );
            assert!(first_commands[0].is_none());
            machine.advance_work().unwrap();
            assert_eq!(machine.lifecycle.pending, Some(earlier));
            assert_eq!(machine.active_invocations(), 2);
            machine.advance_work().unwrap();
            assert_eq!(machine.active_invocations(), 1);
            assert_eq!(
                machine
                    .import_report(&second, &mut second_commands)
                    .unwrap(),
                ImportStatus::Accepted
            );
            machine.advance_work().unwrap();
            assert_eq!(machine.lifecycle.pending, Some(later));
            machine.advance_work().unwrap();
            assert_eq!(machine.active_invocations(), 0);
        },
        false,
        false,
    );
}

/// A failed parallel body leaves the other started body's actual outcome intact.
#[test]
fn parallel_failure_retains_every_started_outcome() {
    parallel_return_case(true);
}

/// Abort discards ordinary journals before the machine retires their report rows.
#[test]
fn abort_preempts_ordinary_parallel_import() {
    parallel_return_case(false);
}

/// Exercises the driver return boundary with and without a callback failure.
fn parallel_return_case(failing: bool) {
    use crate::execution::{
        driver::{
            BatchCallbackOutcome, BatchDriver, Bindings as DriverBindings, ExecutionPolicy, NoClock,
        },
        failure::DeterministicSignal,
        invocation::CallbackOutcome,
    };

    #[derive(Default)]
    struct ParallelResults {
        outcomes: [Option<BatchCallbackOutcome>; 2],
        discarded: bool,
        failing: bool,
    }
    impl DriverBindings<()> for ParallelResults {
        fn supports_parallel_batch(&self) -> bool {
            true
        }

        fn stage_batch<'a, S: SchedulerStorage, E: EffectPolicy<Permits = ()>>(
            &mut self,
            _: &Machine<'_, S, E>,
            tickets: impl Iterator<Item = &'a Invocation<()>>,
        ) -> bool {
            for ticket in tickets {
                let slot = ticket.slot().as_u32();
                let (actual, effect) = if self.failing && slot == 0 {
                    (ActualInvocation::Failed, OutputOutcome::NotReported)
                } else {
                    (
                        ActualInvocation::Body,
                        OutputOutcome::Direct(DirectOutcome::Committed),
                    )
                };
                self.outcomes[slot as usize] = Some(BatchCallbackOutcome { actual, effect });
            }
            true
        }

        fn take_batch_outcome(&mut self, slot: BatchSlot) -> Option<BatchCallbackOutcome> {
            self.outcomes[slot.as_u32() as usize].take()
        }

        fn select_batch_result(&mut self, _: BatchSlot) {
            assert!(!self.failing, "failure must preclude journal import");
        }

        fn discard_batch_results(&mut self) {
            assert!(self.outcomes.iter().all(Option::is_none));
            self.discarded = true;
        }

        fn invoke<S: SchedulerStorage, E: EffectPolicy<Permits = ()>>(
            &mut self,
            _: ReactionIndex,
            _: crate::execution::driver::CallbackAccess<'_, ()>,
            _: &Machine<'_, S, E>,
        ) -> CallbackOutcome {
            panic!("parallel group should not execute on the owner");
        }

        fn commands(&mut self) -> &mut [Option<Command>] {
            &mut []
        }

        fn release(&mut self, _: crate::storage::PayloadHandle) {
            panic!("fixture supplies no payloads");
        }
    }

    fixture(
        |image| {
            let mut machine = machine(image.reborrow());
            let mut gate = DeterministicGate::<2, 8>::new(image, profile().epoch).unwrap();
            let signal = DeterministicSignal::default();
            let mut driver = BatchDriver::<_, (), 2, 4>::new(NoClock, 2).unwrap();
            let mut bindings = ParallelResults {
                failing,
                ..Default::default()
            };
            let mut abort_sent = false;
            let mut terminated = false;
            for _ in 0..256 {
                match driver.step(&mut machine, &mut gate, &signal, &mut bindings) {
                    Err(error) => {
                        assert!(failing);
                        assert_eq!(error, ExecutionError::Invocation);
                        terminated = true;
                        break;
                    }
                    Ok(crate::execution::driver::DriverStep::Terminal(terminal)) => {
                        assert_eq!(terminal, Terminal::Aborted);
                        assert!(abort_sent);
                        terminated = true;
                        break;
                    }
                    _ => {}
                }
                if !failing && bindings.discarded && !abort_sent {
                    machine.request_stop(StopRequest::Abort).unwrap();
                    abort_sent = true;
                }
            }
            assert!(terminated);
            assert!(bindings.discarded);
            assert_eq!(machine.executed_invocations(), 2);
            assert_eq!(
                machine
                    .direct_effects(ReactorIndex::new(1))
                    .unwrap()
                    .commitments,
                1,
            );
        },
        false,
        false,
    );
}

#[test]
fn verification_stop_drains_an_independent_callback_without_completing_the_tag() {
    use core::ops::ControlFlow;
    struct Probe(bool);
    impl RetainedResults<()> for Probe {
        const VERIFY: bool = true;
        const CAPTURE: bool = true;
        fn verify(&mut self, event: Verification) -> Result<ControlFlow<()>, ExecutionError> {
            match event {
                Verification::BeforeDispatch(reaction, _) if reaction == ReactionIndex::new(1) => {
                    self.0 = true;
                    return Ok(ControlFlow::Break(()));
                }
                Verification::Complete(_) => panic!("interrupted tag cannot complete"),
                _ => {}
            }
            Ok(ControlFlow::Continue(()))
        }
    }
    fixture(
        |image| {
            let mut machine = machine(image.reborrow());
            let first = dispatch(&mut machine);
            let signal = crate::execution::failure::DeterministicSignal::default();
            let mut gate = DeterministicGate::<2, 8>::new(image, profile().epoch).unwrap();
            let mut probe = Probe(false);
            let mut outstanding = Some(first);
            for _ in 0..1024 {
                let mut output = StepOutput::new();
                machine
                    .advance_handoff_with_signal(&mut gate, &signal, &mut output, &mut probe)
                    .unwrap();
                match output.take() {
                    Handoff::Invoke { .. } => panic!("unexpected dispatch after divergence"),
                    Handoff::Terminal(result) => {
                        assert!(outstanding.is_none());
                        assert_eq!(result, Terminal::Aborted);
                        assert_eq!(machine.active_invocations(), 0);
                        assert_eq!(
                            machine
                                .direct_effects(ReactorIndex::new(0))
                                .unwrap()
                                .commitments,
                            1
                        );
                        return;
                    }
                    _ => {}
                }
                if let Some(invocation) = outstanding.take_if(|_| probe.0) {
                    machine
                        .record_return(returned(
                            invocation,
                            OutputOutcome::Direct(DirectOutcome::Committed),
                        ))
                        .unwrap();
                }
            }
            panic!("verification stop did not drain");
        },
        false,
        false,
    );
}

/// The first journal can stop verification while the driver waits to import the second.
#[test]
fn verification_discards_the_waiting_batch_journal_in_the_same_turn() {
    use crate::execution::{
        driver::{BatchDriver, Bindings as DriverBindings, DriverStep, ExecutionPolicy, NoClock},
        failure::DeterministicSignal,
        invocation::CallbackOutcome,
    };
    use core::ops::ControlFlow;
    #[derive(Default)]
    struct Probe {
        commands: [Option<Command>; 1],
        callbacks: usize,
        accepted: usize,
        discarded: bool,
    }
    impl DriverBindings<()> for Probe {
        const VERIFY: bool = true;
        fn invoke<S: SchedulerStorage, E: EffectPolicy<Permits = ()>>(
            &mut self,
            _: ReactionIndex,
            _: crate::execution::driver::CallbackAccess<'_, ()>,
            _: &Machine<'_, S, E>,
        ) -> CallbackOutcome {
            self.callbacks += 1;
            self.commands[0] = Some(Command::Stop(StopRequest::Graceful {
                delay: Duration::ZERO,
            }));
            CallbackOutcome::unit()
        }
        fn verify(&mut self, at: Verification) -> Result<ControlFlow<()>, ExecutionError> {
            if at == Verification::Accepted {
                self.accepted += 1;
                return Ok(ControlFlow::Break(()));
            }
            Ok(ControlFlow::Continue(()))
        }
        fn discard_batch_results(&mut self) {
            self.discarded = true;
        }
        fn commands(&mut self) -> &mut [Option<Command>] {
            &mut self.commands
        }
        fn release(&mut self, _: PayloadHandle) {
            panic!("unexpected payload");
        }
    }
    let base = batch();
    let image = LocalScheduleView::new(
        base.enclave().reborrow(),
        LocalScheduleImage {
            capacities: LocalCapacityImage {
                work_per_turn: 4,
                ..base.local().capacities
            },
            ..*base.local()
        },
    )
    .unwrap();
    let mut machine = machine(image.reborrow());
    let mut gate = DeterministicGate::<2, 8>::new(image, profile().epoch).unwrap();
    let signal = DeterministicSignal::default();
    let mut driver = BatchDriver::<_, (), 2, 4>::new(NoClock, 2).unwrap();
    let mut probe = Probe::default();
    for _ in 0..256 {
        if let DriverStep::Terminal(end) = driver
            .step(&mut machine, &mut gate, &signal, &mut probe)
            .unwrap()
        {
            assert_eq!(end, Terminal::Aborted);
            assert!(probe.discarded);
            assert_eq!((probe.callbacks, probe.accepted), (2, 1));
            assert_eq!(machine.active_invocations(), 0);
            return;
        }
    }
    panic!("driver did not retire the interrupted batch");
}
