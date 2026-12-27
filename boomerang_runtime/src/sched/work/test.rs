//! Work-unit and invocation-report tests for canonical machine accounting.
//!
//! Isolated cursor cases use the test-only work entry point to measure heap operations and modal-independent work.
//! Public-entry cases use the matching gate when admission coordination is part of the assertion.
//! The cases retain caller journals, physical outcomes, and payload ownership across bounded rejection paths.
use super::*;
use crate::execution::invocation::{ActualInvocation, Command, InvocationReport};
use crate::sched::effects::{DirectOutcome, NoDeferred, OutputOutcome};
use crate::storage::scheduler::{
    CommandJournal, EventHeap, EventQueue, InlineSchedulerStorage, Journal, SchedulerStorage,
    StorageParts,
};
use crate::{execution::setup::Prepared, sched::machine::*, test_support::images::*};
/// Verifies that an empty heap does not complete an active invocation.
#[test]
fn an_empty_heap_does_not_complete_an_active_invocation() {
    let prepared = Prepared::new(local(), profile(), &Bindings, false).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(prepared.image()).unwrap();
    let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
    let invocation = loop {
        if let Transition::Dispatch(i) = machine.advance_work().unwrap() {
            break i;
        }
    };
    assert!(matches!(
        machine.advance_work().unwrap(),
        Transition::Pending(WaitSet {
            active_invocation: true,
            ..
        })
    ));
    let mut commands = [];
    machine
        .complete(
            invocation,
            InvocationReport {
                actual: ActualInvocation::Body,
                effect: OutputOutcome::NotReported,
                commands: &mut commands,
            },
        )
        .unwrap();
    for _ in 0..100 {
        if matches!(machine.advance_work().unwrap(), Transition::Pending(_)) {
            break;
        }
    }
    assert_eq!(machine.executed_invocations(), 1);
}
/// Verifies that quota changes preserve prior tag timer recurrence.
#[test]
fn quota_changes_preserve_prior_tag_timer_recurrence() {
    for quota in [1, 7] {
        let actions = [ActionImage::new(
            ScopeIndex::new(0),
            ActionSlotIndex::new(0),
            ActionTiming::Timer {
                period_nanos: Some(1_000_000),
            },
            tinymap::SliceRange::new(0, 1),
            None,
        )];
        let image = EnclaveImageView::new(EnclaveImage {
            actions: tinymap::TinyMapRef::from_slice(&actions),
            ..IMAGE.clone()
        })
        .unwrap();
        let local = LocalScheduleView::new(
            image,
            LocalScheduleImage {
                capacities: LocalCapacityImage {
                    work_per_turn: quota,
                    ..CAPACITIES
                },
                ..LOCAL
            },
        )
        .unwrap();
        let prepared = Prepared::new(local, profile(), &Bindings, false).unwrap();
        let storage = InlineSchedulerStorage::<8, 8>::new(prepared.image()).unwrap();
        let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
        for n in 0..3 {
            let invocation = loop {
                if let Transition::Dispatch(i) = machine.advance_work().unwrap() {
                    break i;
                }
            };
            assert_eq!(
                invocation.tag(),
                crate::time::Tag::new(
                    core::time::Duration::from_nanos(50_000_000 + n * 1_000_000),
                    0
                )
            );
            machine
                .complete(
                    invocation,
                    InvocationReport {
                        actual: ActualInvocation::Body,
                        effect: OutputOutcome::NotReported,
                        commands: &mut [],
                    },
                )
                .unwrap();
        }
    }
}

/// Verifies that rejected journal retains commands and known effects.
#[test]
fn rejected_journal_retains_commands_and_known_effects() {
    let reactions = [REACTIONS[0].clone().with_external_effect(true)];
    let image = EnclaveImageView::new(EnclaveImage {
        reactions: tinymap::TinyMapRef::from_slice(&reactions),
        ..IMAGE.clone()
    })
    .unwrap();
    let local = LocalScheduleView::new(image, LOCAL).unwrap();
    let prepared = Prepared::new(
        local,
        crate::execution::setup::ExecutionProfile {
            physical_mapping: true,
            ..profile()
        },
        &Bindings,
        false,
    )
    .unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(prepared.image()).unwrap();
    let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
    let invocation = loop {
        if let Transition::Dispatch(i) = machine.advance_work().unwrap() {
            break i;
        }
    };
    let mut commands = [Some(Command::Schedule {
        action: ActionIndex::new(0),
        delay: core::time::Duration::ZERO,
        payload: None,
    })];
    assert_eq!(
        machine.complete(
            invocation,
            InvocationReport {
                actual: ActualInvocation::Body,
                effect: OutputOutcome::Direct(DirectOutcome::Committed),
                commands: &mut commands
            }
        ),
        Err(crate::error::ExecutionError::Invocation)
    );
    assert!(commands[0].is_some());
    assert_eq!(
        machine.storage.parts().reactors[ReactorIndex::new(0)].commitments,
        1
    );
    assert!(machine.storage.parts().commands.is_empty());
}
/// Retains a device commitment when the callback reports an unauthorized handler.
#[test]
fn rejected_callback_identity_retains_reported_device_commitment() {
    let prepared = Prepared::new(local(), profile(), &Bindings, false).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(prepared.image()).unwrap();
    let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
    let ticket = (0..256)
        .find_map(|_| match machine.advance_work().unwrap() {
            Transition::Dispatch(ticket) => Some(ticket),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        machine.complete(
            ticket,
            InvocationReport {
                actual: ActualInvocation::Handler(ReactionIndex::new(7)),
                effect: OutputOutcome::Direct(DirectOutcome::Committed),
                commands: &mut [],
            }
        ),
        Err(crate::error::ExecutionError::Invocation)
    );
    assert_eq!(
        machine
            .direct_effects(ReactorIndex::new(0))
            .unwrap()
            .commitments,
        1
    );
}

/// Rejects an oversized skipped journal before inspecting any command.
#[test]
fn oversized_skipped_journal_fails_before_command_validation() {
    let image = local();
    let mut gate =
        crate::sched::admission::DeterministicGate::<8, 8>::new(image.reborrow(), profile().epoch)
            .unwrap();
    let prepared = Prepared::new(image, profile(), &Bindings, false).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(prepared.image()).unwrap();
    let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
    let ticket = loop {
        if let Transition::Dispatch(ticket) = machine.advance(&mut gate).unwrap() {
            break ticket;
        }
    };
    let mut commands = core::array::from_fn::<_, 9, _>(|_| None);
    commands[8] = Some(Command::Schedule {
        action: ActionIndex::new(99),
        delay: core::time::Duration::ZERO,
        payload: None,
    });
    assert_eq!(
        machine.complete(
            ticket,
            InvocationReport {
                actual: ActualInvocation::Skipped,
                effect: OutputOutcome::NotReported,
                commands: &mut commands,
            },
        ),
        Err(crate::error::ExecutionError::Capacity {
            resource: "invocation journal",
        }),
    );
    assert!(commands[8].is_some());
    assert!(machine.storage.parts().commands.is_empty());
    assert_eq!(machine.executed_invocations(), 0);
}
/// Verifies that wrong epoch report does not release current invocation.
#[test]
fn wrong_epoch_report_does_not_release_current_invocation() {
    /// Creates a fresh test machine for cross-epoch report validation.
    fn make(epoch: u64) -> Machine<'static, InlineSchedulerStorage<8, 8>, NoDeferred> {
        let prepared = Prepared::new(
            local(),
            crate::execution::setup::ExecutionProfile {
                epoch: crate::time::ExecutionEpoch(epoch),
                ..profile()
            },
            &Bindings,
            false,
        )
        .unwrap();
        let storage = InlineSchedulerStorage::new(prepared.image()).unwrap();
        Machine::new(prepared, storage, NoDeferred).unwrap()
    }
    let mut first = make(1);
    let mut second = make(2);
    let ticket = loop {
        if let Transition::Dispatch(i) = first.advance_work().unwrap() {
            break i;
        }
    };
    let second_ticket = loop {
        if let Transition::Dispatch(i) = second.advance_work().unwrap() {
            break i;
        }
    };
    assert_eq!(
        second.complete(
            ticket,
            InvocationReport {
                actual: ActualInvocation::Body,
                effect: OutputOutcome::NotReported,
                commands: &mut []
            }
        ),
        Err(crate::error::ExecutionError::StaleIdentity)
    );
    assert!(matches!(
        second.advance_work().unwrap(),
        Transition::Pending(WaitSet {
            active_invocation: true,
            ..
        })
    ));
    second
        .complete(
            second_ticket,
            InvocationReport {
                actual: ActualInvocation::Body,
                effect: OutputOutcome::NotReported,
                commands: &mut [],
            },
        )
        .unwrap();
}
/// Verifies that invalid later command prevents all internal publication.
#[test]
fn invalid_later_command_prevents_all_internal_publication() {
    let prepared = Prepared::new(local(), profile(), &Bindings, false).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(prepared.image()).unwrap();
    let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
    let ticket = loop {
        if let Transition::Dispatch(i) = machine.advance_work().unwrap() {
            break i;
        }
    };
    let mut commands = [Some(Command::Schedule {
        action: ActionIndex::new(99),
        delay: core::time::Duration::ZERO,
        payload: None,
    })];
    assert!(machine
        .complete(
            ticket,
            InvocationReport {
                actual: ActualInvocation::Body,
                effect: OutputOutcome::NotReported,
                commands: &mut commands
            }
        )
        .is_err());
    assert!(commands[0].is_some());
    assert!(machine.storage.parts().events.is_empty());
}

/// Verifies that each quota one turn performs at most one heap operation.
#[test]
fn each_quota_one_turn_performs_at_most_one_heap_operation() {
    /// Test event queue that counts actual heap mutations.
    struct Counted {
        /// Concrete event heap used by the bounded-turn test.
        heap: EventHeap<8>,
        /// Number of heap mutations performed by the measured turn.
        operations: usize,
    }
    impl EventQueue for Counted {
        /// Returns the fixed event capacity used by the bounded-turn test.
        fn capacity(&self) -> usize {
            8
        }
        /// Reads the number of events in the instrumented heap.
        fn len(&self) -> usize {
            self.heap.len()
        }
        /// Borrows the earliest event without counting a heap mutation.
        fn peek(&self) -> Option<&Event> {
            self.heap.peek()
        }
        /// Borrows one heap slot without counting a mutation.
        fn at(&self, index: usize) -> Option<&Event> {
            self.heap.at(index)
        }
        /// Counts one insertion attempt and preserves event ownership on rejection.
        fn push(&mut self, e: Event) -> Result<(), Event> {
            self.operations += 1;
            self.heap.push(e)
        }
        /// Counts one earliest-event removal attempt.
        fn pop(&mut self) -> Option<Event> {
            self.operations += 1;
            self.heap.pop()
        }
        /// Counts one indexed removal attempt for bounded modal maintenance.
        fn remove(&mut self, index: usize) -> Option<Event> {
            self.operations += 1;
            self.heap.remove(index)
        }
    }
    /// Test storage that replaces only the event queue with instrumentation.
    struct Storage {
        /// Canonical inline storage for all non-instrumented domains.
        inner: InlineSchedulerStorage<8, 8>,
        /// Instrumented event heap used to count bounded-turn mutations.
        events: Counted,
    }
    impl SchedulerStorage for Storage {
        type Events = Counted;
        type Commands = Journal<8>;

        /// Reports the underlying canonical storage domains and declared capacities.
        fn shape(&self) -> crate::storage::StorageShape {
            self.inner.shape()
        }
        /// Borrows canonical state with the instrumented event queue substituted.
        fn parts(&mut self) -> StorageParts<'_, Self::Events, Self::Commands> {
            let parts = self.inner.parts();
            StorageParts {
                invocations: parts.invocations,
                reactors: parts.reactors,
                actions: parts.actions,
                ports: parts.ports,
                modes: parts.modes,
                scopes: parts.scopes,
                reactions: parts.reactions,
                events: &mut self.events,
                commands: parts.commands,
            }
        }
        fn invocation_values(
            &self,
        ) -> tinymap::TinyMapRef<'_, crate::storage::BatchSlot, crate::sched::machine::InvocationSlot>
        {
            self.inner.invocation_values()
        }
        /// Borrows the underlying current-tag action values.
        fn action_values(&self) -> tinymap::TinyMapRef<'_, ActionIndex, ActionState> {
            self.inner.action_values()
        }
        /// Borrows the underlying current-tag port values.
        fn port_values(&self) -> tinymap::TinyMapRef<'_, PortIndex, PortState> {
            self.inner.port_values()
        }
        /// Borrows the underlying canonical reactor summaries.
        fn reactor_values(
            &self,
        ) -> tinymap::TinyMapRef<'_, boomerang_runtime_types::image::ReactorIndex, ReactorState>
        {
            self.inner.reactor_values()
        }
    }
    let actions = [ActionImage::new(
        ScopeIndex::new(0),
        ActionSlotIndex::new(0),
        ActionTiming::Timer {
            period_nanos: Some(1_000_000),
        },
        tinymap::SliceRange::new(0, 1),
        None,
    )];
    let image = EnclaveImageView::new(EnclaveImage {
        actions: tinymap::TinyMapRef::from_slice(&actions),
        ..IMAGE.clone()
    })
    .unwrap();
    let image = LocalScheduleView::new(image, LOCAL).unwrap();
    let prepared = Prepared::new(image, profile(), &Bindings, false).unwrap();
    let inner = InlineSchedulerStorage::new(prepared.image()).unwrap();
    let mut machine = Machine::new(
        prepared,
        Storage {
            inner,
            events: Counted {
                heap: EventHeap::default(),
                operations: 0,
            },
        },
        NoDeferred,
    )
    .unwrap();
    for _ in 0..100 {
        machine.storage.events.operations = 0;
        let transition = machine.advance_work().unwrap();
        assert!(machine.storage.events.operations <= 1);
        if matches!(transition, Transition::Dispatch(_)) {
            return;
        }
    }
    panic!("dispatch did not progress");
}

/// Event capacity rejection leaves the complete result with its caller.
#[test]
fn event_capacity_failure_rejects_the_complete_result_and_retains_both_payloads() {
    let prepared = Prepared::new(scheduling_local(), profile(), &Bindings, false).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(prepared.image()).unwrap();
    let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
    let ticket = loop {
        if let Transition::Dispatch(i) = machine.advance_work().unwrap() {
            break i;
        }
    };
    for sequence in 0..7 {
        machine
            .storage
            .parts()
            .events
            .push(Event {
                tag: ticket.tag(),
                sequence,
                target: EventTarget::Action(ActionIndex::new(0)),
                modal_revision: 0,
                payload: None,
                suspended: None,
            })
            .unwrap();
    }
    let slots = crate::storage::inline_table::<crate::storage::PayloadSlot, _, 2>(2, |_| {
        crate::storage::Slot::default()
    })
    .unwrap();
    let mut pool = crate::storage::PayloadPool::new(crate::time::ExecutionEpoch(1), slots).unwrap();
    let mut commands = [7, 8].map(|value| {
        Some(Command::Schedule {
            action: ActionIndex::new(0),
            delay: core::time::Duration::ZERO,
            payload: Some(pool.insert(value).unwrap()),
        })
    });
    assert!(matches!(
        machine.complete(
            ticket,
            InvocationReport {
                actual: ActualInvocation::Body,
                effect: OutputOutcome::NotReported,
                commands: &mut commands,
            },
        ),
        Err(crate::error::ExecutionError::Capacity { resource: "events" })
    ));
    assert_eq!(machine.storage.parts().events.len(), 7);
    for (command, expected) in commands.into_iter().zip([7, 8]) {
        let Some(Command::Schedule {
            payload: Some(payload),
            ..
        }) = command
        else {
            panic!("rejected payload did not remain with the caller");
        };
        assert_eq!(pool.take(payload), Ok(expected));
    }
    assert!(matches!(
        machine.advance_work().unwrap(),
        Transition::Terminal(Terminal::Failed(_))
    ));
}
/// A malformed size hint cannot bypass the compiled result bound.
#[test]
fn typed_preflight_checks_effects_actually_yielded() {
    use crate::execution::invocation::CommandEffect;

    struct Underreported(usize);

    impl Iterator for Underreported {
        type Item = CommandEffect;

        fn next(&mut self) -> Option<Self::Item> {
            self.0 = self.0.checked_sub(1)?;
            Some(CommandEffect::Schedule {
                action: ActionIndex::new(0),
                delay: core::time::Duration::ZERO,
            })
        }

        fn size_hint(&self) -> (usize, Option<usize>) {
            (0, Some(0))
        }
    }
    impl ExactSizeIterator for Underreported {}

    let prepared = Prepared::new(scheduling_local(), profile(), &Bindings, false).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(prepared.image()).unwrap();
    let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
    assert!(matches!(
        machine.preflight_result(
            (ReactionIndex::new(0), Tag::ZERO),
            ActualInvocation::Body,
            true,
            true,
            &mut Underreported(5),
            None,
        ),
        Err(crate::error::ExecutionError::Capacity {
            resource: "invocation journal"
        })
    ));
    assert!(machine.storage.parts().events.is_empty());
    assert!(machine.take_rejected_command().is_none());
    assert_eq!(machine.provisional_count(), 0);
}

/// A deterministic graceful-stop overflow rejects the entire callback result.
#[test]
fn overflowing_local_stop_rejects_preceding_schedule() {
    use crate::sched::lifecycle::StopRequest;

    let prepared = Prepared::new(scheduling_local(), profile(), &Bindings, false).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(prepared.image()).unwrap();
    let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
    let ticket = (0..1000)
        .find_map(|_| match machine.advance_work().unwrap() {
            Transition::Dispatch(ticket) => Some(ticket),
            _ => None,
        })
        .expect("the timer did not dispatch");
    let mut commands = [
        Some(Command::Schedule {
            action: ActionIndex::new(0),
            delay: core::time::Duration::ZERO,
            payload: None,
        }),
        Some(Command::Stop(StopRequest::Graceful {
            delay: core::time::Duration::MAX,
        })),
    ];
    assert_eq!(
        machine.complete(
            ticket,
            InvocationReport {
                actual: ActualInvocation::Body,
                effect: OutputOutcome::NotReported,
                commands: &mut commands,
            },
        ),
        Err(crate::error::ExecutionError::Timing)
    );
    assert!(commands.iter().all(Option::is_some));
    assert!(machine.storage.parts().events.is_empty());
}
/// Verifies that foreign payload rejection retains caller ownership.
#[test]
fn foreign_payload_rejection_retains_caller_ownership() {
    let prepared = Prepared::new(scheduling_local(), profile(), &Bindings, false).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(prepared.image()).unwrap();
    let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
    let ticket = loop {
        if let Transition::Dispatch(i) = machine.advance_work().unwrap() {
            break i;
        }
    };
    let slots = crate::storage::inline_table::<crate::storage::PayloadSlot, _, 1>(1, |_| {
        crate::storage::Slot::default()
    })
    .unwrap();
    let mut pool = crate::storage::PayloadPool::new(crate::time::ExecutionEpoch(2), slots).unwrap();
    let mut commands = [Some(Command::Schedule {
        action: ActionIndex::new(0),
        delay: core::time::Duration::ZERO,
        payload: Some(pool.insert(9).unwrap()),
    })];
    assert_eq!(
        machine.complete(
            ticket,
            InvocationReport {
                actual: ActualInvocation::Body,
                effect: OutputOutcome::NotReported,
                commands: &mut commands
            }
        ),
        Err(crate::error::ExecutionError::StaleIdentity)
    );
    let Some(Command::Schedule {
        payload: Some(payload),
        ..
    }) = commands[0].take()
    else {
        panic!("ownership lost");
    };
    assert_eq!(pool.take(payload), Ok(9));
}

/// One ingress pass suffices while the producer revision remains unchanged.
#[test]
fn unchanged_ingress_does_not_rescan_slots_between_work_units() {
    let view = LocalScheduleView::new(
        EnclaveImageView::new(IMAGE.clone()).unwrap(),
        LocalScheduleImage {
            capacities: LocalCapacityImage {
                admissions: 64,
                ..CAPACITIES
            },
            ..LOCAL
        },
    )
    .unwrap();
    let prepared = Prepared::new(view, profile(), &Bindings, false).unwrap();
    let mut gate = crate::sched::admission::DeterministicGate::<64, 8>::new(
        prepared.image().reborrow(),
        prepared.profile().epoch,
    )
    .unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(prepared.image()).unwrap();
    let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
    // The budget allows one 64-slot ingress pass and 64 actual scheduler units.
    // It does not allow a fresh capacity scan before each startup or selection unit.
    let invocation = (0..128)
        .find_map(|_| match machine.advance(&mut gate).unwrap() {
            Transition::Dispatch(invocation) => Some(invocation),
            _ => None,
        })
        .expect("unchanged ingress repeatedly consumed the scheduler work budget");
    assert_eq!(invocation.reaction(), ReactionIndex::new(0));
    assert_eq!(
        invocation.tag(),
        crate::time::Tag::new(core::time::Duration::from_millis(50), 0)
    );
}
