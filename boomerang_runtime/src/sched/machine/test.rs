//! Regression tests for machine ownership, readiness selection, and modal maintenance.
//!
//! The setup removes an event into the modal cursor before requesting abort or failure.
//! The production machine must return that held payload exactly once through its release transition.
use super::*;
use crate::{
    execution::setup::BindingRegistry,
    sched::{admission::DeterministicGate, effects::NoDeferred},
    storage::{scheduler::*, *},
    test_support::{images::*, modal_images},
    time::ExecutionEpoch,
};
use boomerang_runtime_types::image::{
    BindingKind, BindingSlotIndex, EnclaveImageView, LocalScheduleImage, ModeEffectImage,
    ModeIndex, TransitionKind,
};
use tinymap::{SliceRange, TinyMapRef};

/// Global and scope projections of one declaration consume one event slot during shutdown.
#[test]
fn overlapping_shutdown_projections_fit_one_event_slot() {
    let base = shutdown_timer();
    let mut local = *base.local();
    local.capacities.events = 1;
    let image =
        boomerang_runtime_types::image::LocalScheduleView::new(base.enclave().reborrow(), local)
            .unwrap();
    let mut gate = DeterministicGate::<2, 1>::new(image.reborrow(), profile().epoch).unwrap();
    let prepared = Prepared::new(image, profile(), &Bindings, false).unwrap();
    type Storage = ExactSchedulerStorage<(), 1, 2, 0, 0, 1, 2, 1, 4, 2, 1, 0>;
    let storage = Storage::new(prepared.image().enclave().reactors().as_slice(), ()).unwrap();
    let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
    machine
        .request_stop(StopRequest::Graceful {
            delay: Duration::ZERO,
        })
        .unwrap();
    let mut callbacks = 0;
    for _ in 0..256 {
        match machine.advance(&mut gate).unwrap() {
            Transition::Dispatch(ticket) => {
                callbacks += 1;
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
            }
            Transition::Terminal(Terminal::Graceful) => {
                assert_eq!(callbacks, 1);
                return;
            }
            Transition::Continue | Transition::Pending(_) => {}
            _ => panic!("unexpected shutdown handoff"),
        }
    }
    panic!("shutdown did not complete");
}

/// A different priority order must fail setup even when every domain length matches.
#[test]
fn ranked_storage_checks_the_prepared_schedule_order() {
    type Storage = ExactSchedulerStorage<RankedReady<2, 1>, 2, 1, 0, 0, 2, 2, 8, 4, 2, 1, 0>;
    static ORDER: [ReactionIndex; 2] = [ReactionIndex::new(0), ReactionIndex::new(1)];
    let base = crate::test_support::images::batch();
    for priorities in [[0, 0], [1, 0]] {
        let policies =
            priorities.map(
                |priority| boomerang_runtime_types::image::ReactionPolicyImage {
                    priority,
                    ..POLICY
                },
            );
        let schedule = LocalScheduleView::new(
            base.enclave().reborrow(),
            LocalScheduleImage {
                capacities: CAPACITIES,
                reactions: TinyMapRef::from_slice(&policies),
                ..*base.local()
            },
        )
        .unwrap();
        let storage = Storage::new(
            schedule.enclave().reactors().as_slice(),
            RankedReady::new(&[0, 1], &ORDER),
        )
        .unwrap();
        let prepared = Prepared::new(schedule, profile(), &Bindings, false).unwrap();
        let result = Machine::new(prepared, storage, NoDeferred);
        if priorities == [0, 0] {
            result.unwrap();
        } else {
            assert!(matches!(result, Err(SetupError::ReadinessOrder)));
        }
    }
}

/// Effect preparation belongs to the worker after the invocation selection commits.
#[test]
fn effect_preparation_runs_outside_the_admission_gate() {
    use crate::sched::admission::{AdmissionGate, AdmissionState};
    use crate::time::ProgressBound;
    use core::cell::Cell;

    struct Gate<'a, G> {
        inner: G,
        entered: &'a Cell<bool>,
    }
    impl<G: AdmissionGate> AdmissionGate for Gate<'_, G> {
        fn with<R>(&mut self, operation: impl FnOnce(&mut AdmissionState<'_>) -> R) -> R {
            self.entered.set(true);
            let result = self.inner.with(operation);
            self.entered.set(false);
            result
        }
    }
    struct Effects<'a>(&'a Cell<bool>);
    impl EffectPolicy for Effects<'_> {
        type Permits = ();
        fn supports_deferred(&self) -> bool {
            false
        }
        fn validate(
            &self,
            c: boomerang_runtime_types::image::LocalCapacityImage,
            e: ExecutionEpoch,
        ) -> Result<(), SetupError<'static>> {
            NoDeferred.validate(c, e)
        }
        fn prepare(&mut self, request: EffectReservation) -> Result<Option<()>, ExecutionError> {
            assert!(
                !self.0.get(),
                "effect preparation retained the admission gate"
            );
            NoDeferred.prepare(request)
        }
        fn cancel_preparation(&mut self) -> Result<bool, ExecutionError> {
            NoDeferred.cancel_preparation()
        }
        fn submitted(&self, permits: &()) -> u32 {
            NoDeferred.submitted(permits)
        }
        fn report(
            &mut self,
            slot: crate::storage::BatchSlot,
            sequence: u64,
            reaction: ReactionIndex,
            permits: (),
        ) -> Result<(), ExecutionError> {
            NoDeferred.report(slot, sequence, reaction, permits)
        }
        fn applying_report(&self, _: crate::storage::BatchSlot, _: u64) -> bool {
            false
        }
        fn step(&mut self) -> Result<EffectStep, ExecutionError> {
            NoDeferred.step()
        }
        fn cancel_pending(&mut self) -> Result<EffectStep, ExecutionError> {
            NoDeferred.cancel_pending()
        }
        fn any_pending(&self) -> bool {
            false
        }
        fn unfolded_summary(&self, reactor: ReactorIndex) -> EffectSummary {
            NoDeferred.unfolded_summary(reactor)
        }
        fn pending(&self, reactor: ReactorIndex, bound: ProgressBound) -> bool {
            NoDeferred.pending(reactor, bound)
        }
    }
    let entered = Cell::new(false);
    let prepared = Prepared::new(local(), profile(), &Bindings, false).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(prepared.image()).unwrap();
    let inner =
        DeterministicGate::<2, 8>::new(prepared.image().reborrow(), profile().epoch).unwrap();
    let mut machine = Machine::new(prepared, storage, Effects(&entered)).unwrap();
    let mut gate = Gate {
        inner,
        entered: &entered,
    };
    let ticket = (0..256)
        .find_map(|_| match machine.advance(&mut gate).unwrap() {
            Transition::Dispatch(ticket) => Some(ticket),
            _ => None,
        })
        .expect("timer did not dispatch");
    assert_eq!(ticket.reaction(), ReactionIndex::new(0));
}

/// Test binding registry for the modal descriptor's declared callback kinds.
struct Registry;
impl BindingRegistry for Registry {
    /// Returns the callback kind declared by the modal fixture descriptor.
    fn kind(&self, slot: BindingSlotIndex) -> Option<BindingKind> {
        match slot.as_u32() {
            0 => Some(BindingKind::StateInitializer),
            1..=3 => Some(BindingKind::Reaction),
            4 => Some(BindingKind::Action),
            _ => None,
        }
    }
}

/// The worker completes accepted publication before it starts failure cleanup.
#[test]
fn peer_failure_does_not_discard_accepted_local_commands() {
    use crate::execution::invocation::ActualInvocation;
    use crate::sched::effects::OutputOutcome;

    let image = scheduling_local();
    let mut gate = DeterministicGate::<8, 8>::new(image.reborrow(), profile().epoch).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(&image).unwrap();
    let mut machine = Machine::new(
        Prepared::new(image, profile(), &Bindings, false).unwrap(),
        storage,
        NoDeferred,
    )
    .unwrap();
    let mut pool = PayloadPool::new(
        profile().epoch,
        inline_table::<PayloadSlot, _, 2>(2, |_| Slot::default()).unwrap(),
    )
    .unwrap();
    let ticket = (0..1000)
        .find_map(|_| match machine.advance(&mut gate).unwrap() {
            Transition::Dispatch(ticket) => Some(ticket),
            Transition::Continue => None,
            _ => panic!("unexpected transition before callback"),
        })
        .expect("timer did not dispatch");
    let mut commands = [42, 43].map(|value| {
        Some(Command::Schedule {
            action: ActionIndex::new(0),
            delay: Duration::from_nanos(1),
            payload: Some(pool.insert(value).unwrap()),
        })
    });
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
    assert!(commands.iter().all(Option::is_none));
    let tag = machine
        .current
        .unwrap()
        .checked_delay(Duration::from_nanos(1))
        .unwrap();
    machine.fail(ExecutionError::Platform);

    for expected in 1..=2 {
        assert!(matches!(
            machine.advance(&mut gate),
            Ok(Transition::Continue)
        ));
        let events = machine.storage.parts().events;
        assert_eq!(events.len(), expected);
        assert_eq!(events.peek().unwrap().tag, tag);
        assert_eq!(machine.active_invocations(), 1);
    }
    assert!(matches!(
        machine.advance(&mut gate),
        Ok(Transition::Continue)
    ));
    assert_eq!(machine.active_invocations(), 0);

    let mut released = std::vec::Vec::new();
    let mut terminal = None;
    for _ in 0..1000 {
        match machine.advance(&mut gate).unwrap() {
            Transition::Release(payload) => released.push(pool.take(payload).unwrap()),
            Transition::Terminal(result) => {
                terminal = Some(result);
                break;
            }
            Transition::Dispatch(_) => panic!("failed worker dispatched another callback"),
            _ => (),
        }
    }
    assert_eq!(released, [42, 43]);
    assert_eq!(terminal, Some(Terminal::Failed(ExecutionError::Platform)));
}

/// Verifies that abort and failure release the event held by a modal cursor.
#[test]
fn abort_and_failure_release_the_event_held_by_a_modal_cursor() {
    for failure in [false, true] {
        let policies = [POLICY; 3];
        let ranges = [SliceRange::new(0, 1); 3];
        let view = LocalScheduleView::new(
            EnclaveImageView::new(modal_images::modal(TransitionKind::History)).unwrap(),
            LocalScheduleImage {
                reactions: TinyMapRef::from_slice(&policies),
                action_dependants: TinyMapRef::from_slice(&ranges),
                reaction_dependants: TinyMapRef::from_slice(&ranges),
                ..LOCAL
            },
        )
        .unwrap();
        let options = crate::execution::setup::ExecutionProfile {
            physical_mapping: true,
            ..profile()
        };
        let mut gate = DeterministicGate::<8, 8>::new(view.reborrow(), options.epoch).unwrap();
        let storage = InlineSchedulerStorage::<8, 8>::new(&view).unwrap();
        let mut machine = Machine::new(
            Prepared::new(view, options, &Registry, false).unwrap(),
            storage,
            NoDeferred,
        )
        .unwrap();
        let mut pool = PayloadPool::new(
            ExecutionEpoch(1),
            inline_table::<PayloadSlot, _, 1>(1, |_| Slot::default()).unwrap(),
        )
        .unwrap();
        machine
            .storage
            .parts()
            .events
            .push(Event {
                tag: Tag::new(Duration::from_nanos(10), 0),
                sequence: 1,
                target: EventTarget::Action(ActionIndex::new(2)),
                payload: Some(pool.insert(31).unwrap()),
                suspended: None,
                modal_revision: 0,
            })
            .unwrap();
        let mut modal = ModalWork::transition(
            ModeEffectImage {
                target: ModeIndex::new(1),
                transition: TransitionKind::History,
            },
            ReactionIndex::new(0),
            Tag::ZERO,
            1,
        );
        for _ in 0..1000 {
            assert!(matches!(
                modal.unit(machine.prepared.image(), &mut machine.storage.parts()),
                Ok(ModalStep::Continue)
            ));
            if machine.storage.parts().events.is_empty() {
                break;
            }
        }
        assert!(machine.storage.parts().events.is_empty());
        machine.modal = Some(modal);
        if failure {
            machine.fail(ExecutionError::Platform);
        } else {
            machine.request_stop(StopRequest::Abort).unwrap();
        }
        let mut released = 0;
        for _ in 0..10000 {
            match machine.advance(&mut gate).unwrap() {
                Transition::Release(payload) => {
                    assert_eq!(pool.take(payload).unwrap(), 31);
                    released += 1;
                }
                Transition::Terminal(_) => break,
                _ => {}
            }
        }
        assert_eq!(released, 1);
    }
}

/// Repeated resets can reuse only the queue slots they release before the schedule suffix.
#[test]
fn reset_preflight_reserves_the_queue_peak_and_reuses_discarded_slots() {
    use boomerang_runtime_types::image::{EnclaveImage, ReactionImage};
    let raw = modal_images::modal(TransitionKind::Reset);
    let selected = ReactionIndex::new(1);
    let original = &raw.reactions[selected];
    let effect = original.mode_effect().unwrap();
    let consumer = &raw.reactions[ReactionIndex::new(2)];
    let reactions = [
        raw.reactions[ReactionIndex::new(0)].clone(),
        ReactionImage::new(
            original.reactor(),
            original.scope(),
            original.dependency_level(),
            original.binding(),
            original.use_ports(),
            original.effect_ports(),
            SliceRange::new(0, 1),
            original.enabled_modes(),
        )
        .with_mode_effect(effect),
        ReactionImage::new(
            consumer.reactor(),
            consumer.scope(),
            consumer.dependency_level(),
            consumer.binding(),
            consumer.use_ports(),
            consumer.effect_ports(),
            SliceRange::new(1, 0),
            consumer.enabled_modes(),
        )
        .with_external_effect(consumer.external_effect()),
    ];
    let actions = [ActionIndex::new(2)];
    let ranges = [SliceRange::new(0, 1); 3];
    let policies = [POLICY; 3];
    let view = LocalScheduleView::new(
        EnclaveImageView::new(EnclaveImage {
            reactions: TinyMapRef::from_slice(&reactions),
            reaction_actions: &actions,
            ..raw
        })
        .unwrap(),
        LocalScheduleImage {
            reactions: TinyMapRef::from_slice(&policies),
            action_dependants: TinyMapRef::from_slice(&ranges),
            reaction_dependants: TinyMapRef::from_slice(&ranges),
            ..LOCAL
        },
    )
    .unwrap();
    let options = crate::execution::setup::ExecutionProfile {
        physical_mapping: true,
        ..profile()
    };
    for reclaimable in [1, 2] {
        let prepared = Prepared::new(view.reborrow(), options, &Registry, false).unwrap();
        let storage = InlineSchedulerStorage::<8, 8>::new(&view).unwrap();
        let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
        let mut gate = DeterministicGate::<8, 8>::new(view.reborrow(), options.epoch).unwrap();
        let event = |action, nanos| Event {
            tag: Tag::new(Duration::from_nanos(nanos), 0),
            sequence: nanos,
            target: EventTarget::Action(ActionIndex::new(action)),
            payload: None,
            suspended: None,
            modal_revision: 0,
        };
        machine.storage.parts().events.push(event(1, 1)).unwrap();
        let ticket = (0..256)
            .find_map(|_| match machine.advance(&mut gate).unwrap() {
                Transition::Dispatch(ticket) => Some(ticket),
                _ => None,
            })
            .expect("modal callback");
        assert_eq!(ticket.reaction(), selected);
        for i in 0..8 {
            machine
                .storage
                .parts()
                .events
                .push(event(if i < reclaimable { 2 } else { 0 }, 10 + i))
                .unwrap();
        }
        let mut commands = [
            Some(Command::Mode(effect)),
            Some(Command::Mode(effect)),
            Some(Command::Schedule {
                action: actions[0],
                delay: Duration::from_nanos(2),
                payload: None,
            }),
        ];
        let result = machine.complete(
            ticket,
            InvocationReport {
                actual: ActualInvocation::Body,
                effect: OutputOutcome::NotReported,
                commands: &mut commands,
            },
        );
        if reclaimable == 1 {
            assert_eq!(result, Err(ExecutionError::Capacity { resource: "events" }));
            assert!(commands.iter().all(Option::is_some));
            assert_eq!(machine.storage.parts().events.len(), 8);
        } else {
            result.unwrap();
            assert!(commands.iter().all(Option::is_none));
            machine.fail(ExecutionError::Platform);
            for _ in 0..1024 {
                if machine.active_invocations() == 0 {
                    break;
                }
                assert!(matches!(
                    machine.advance(&mut gate).unwrap(),
                    Transition::Continue
                ));
            }
            assert_eq!(machine.active_invocations(), 0);
            assert_eq!(machine.storage.parts().events.len(), 8);
        }
    }
}

/// Rejects modal reports inside committed finality before transferring their commands.
#[test]
fn modal_reports_respect_committed_finality_through_the_production_gate() {
    use crate::sched::admission::{AdmissionExt, NativeInput};
    use crate::time::{ClockSample, ProgressBound};

    for committed in [None, Some(false), Some(true)] {
        let descriptor = modal_images::modal(TransitionKind::History);
        let reactions = [
            descriptor.reactions[ReactionIndex::new(0)]
                .clone()
                .with_external_effect(true),
            descriptor.reactions[ReactionIndex::new(1)].clone(),
            descriptor.reactions[ReactionIndex::new(2)].clone(),
        ];
        let policies = [POLICY; 3];
        let ranges = [SliceRange::new(0, 1); 3];
        let view = LocalScheduleView::new(
            EnclaveImageView::new(boomerang_runtime_types::image::EnclaveImage {
                reactions: TinyMapRef::from_slice(&reactions),
                ..descriptor
            })
            .unwrap(),
            LocalScheduleImage {
                reactions: TinyMapRef::from_slice(&policies),
                action_dependants: TinyMapRef::from_slice(&ranges),
                reaction_dependants: TinyMapRef::from_slice(&ranges),
                ..LOCAL
            },
        )
        .unwrap();
        let options = crate::execution::setup::ExecutionProfile {
            physical_mapping: true,
            ..profile()
        };
        let mut gate = DeterministicGate::<8, 8>::new(view.reborrow(), options.epoch).unwrap();
        let storage = InlineSchedulerStorage::<8, 8>::new(&view).unwrap();
        let mut machine = Machine::new(
            Prepared::new(view, options, &Registry, false).unwrap(),
            storage,
            NoDeferred,
        )
        .unwrap();
        let mut pool = PayloadPool::new(
            ExecutionEpoch(1),
            inline_table::<PayloadSlot, _, 1>(1, |_| Slot::default()).unwrap(),
        )
        .unwrap();
        let sample = ClockSample {
            epoch: ExecutionEpoch(1),
            elapsed: Duration::from_nanos(1),
        };
        let reservation = gate.reserve(ActionIndex::new(0)).unwrap();
        machine.observe_clock(sample).unwrap();
        gate.publish(
            reservation,
            NativeInput {
                action: ActionIndex::new(0),
                capture: sample,
                payload: pool.insert(37).unwrap(),
            },
        )
        .unwrap();
        let ticket = (0..1000)
            .find_map(|_| match machine.advance(&mut gate).unwrap() {
                Transition::Dispatch(ticket) => Some(ticket),
                _ => None,
            })
            .unwrap();
        let reactor = ReactorIndex::new(0);
        if let Some(time_bound) = committed {
            let bound = if time_bound {
                ProgressBound::ThroughTime(sample.elapsed)
            } else {
                ProgressBound::ThroughTag(ticket.tag)
            };
            // Inject contradictory finality to test defensive report validation.
            // A valid proof retains this active invocation and cannot publish this bound.
            machine.storage.parts().reactors[reactor].finality = Some(bound);
            gate.with(|state| state.publish_bound(reactor, bound));
        }
        let mut commands = [Some(Command::Mode(ModeEffectImage {
            target: ModeIndex::new(1),
            transition: TransitionKind::History,
        }))];
        let result = machine.complete(
            ticket,
            InvocationReport {
                actual: ActualInvocation::Body,
                effect: OutputOutcome::Direct(DirectOutcome::Committed),
                commands: &mut commands,
            },
        );
        assert_eq!(machine.storage.parts().reactors[reactor].commitments, 1);
        if committed.is_some() {
            assert_eq!(result, Err(ExecutionError::Invocation));
            assert!(commands[0].is_some());
            assert!(machine.storage.parts().commands.is_empty());
            assert_eq!(
                machine.storage.parts().reactors[reactor].mode,
                Some(ModeIndex::new(0))
            );
        } else {
            result.unwrap();
            assert!(commands[0].is_none());
        }
        let mut released = 0;
        for _ in 0..10000 {
            match machine.advance(&mut gate).unwrap() {
                Transition::Release(payload) => {
                    assert_eq!(pool.take(payload).unwrap(), 37);
                    released += 1;
                }
                Transition::Terminal(_) if committed.is_some() => break,
                Transition::Pending(_) if committed.is_none() => break,
                _ => {}
            }
        }
        assert_eq!(released, 1);
        if committed.is_none() {
            assert_eq!(
                machine.storage.parts().reactors[reactor].mode,
                Some(ModeIndex::new(1))
            );
            assert!(machine.active_invocations() == 0);
        }
    }
}

/// Sparse readiness must not spend the turn budget on unrelated reaction rows.
#[test]
fn sparse_readiness_skips_unrelated_reaction_rows() {
    readiness_budget(&[63]);
}

/// Equal-rank batches require no complete rescan before each callback.
#[test]
fn equal_rank_batches_skip_repeated_selection_scans() {
    readiness_budget(&(0..64).collect::<std::vec::Vec<_>>());
}

/// Runs a real timer trigger batch under a bounded callback-selection budget.
fn readiness_budget(indices: &[u32]) {
    use boomerang_runtime_types::image::{
        ActionImage, ActionSlotIndex, ActionTiming, EnclaveImage, LevelReactionImage, ScopeIndex,
        StorageBounds,
    };
    const COUNT: usize = 64;
    let reactions: [_; COUNT] = core::array::from_fn(|_| REACTIONS[0].clone());
    let policies = [POLICY; COUNT];
    let dependants = [SliceRange::new(0, 1); COUNT];
    let triggers: std::vec::Vec<_> = indices
        .iter()
        .map(|&index| LevelReactionImage::new(0, ReactionIndex::new(index)))
        .collect();
    let actions = [ActionImage::new(
        ScopeIndex::new(0),
        ActionSlotIndex::new(0),
        ActionTiming::Timer { period_nanos: None },
        SliceRange::new(0, indices.len() as u32),
        None,
    )];
    let bounds = StorageBounds::new(1, COUNT as u32, 1, 0, 0, 0);
    let view = LocalScheduleView::new(
        EnclaveImageView::new(EnclaveImage {
            reactions: TinyMapRef::from_slice(&reactions),
            actions: TinyMapRef::from_slice(&actions),
            reaction_triggers: &triggers,
            storage_bounds: &bounds,
            ..IMAGE.clone()
        })
        .unwrap(),
        LocalScheduleImage {
            reactions: TinyMapRef::from_slice(&policies),
            reaction_dependants: TinyMapRef::from_slice(&dependants),
            ..LOCAL
        },
    )
    .unwrap();
    let prepared = Prepared::new(view, profile(), &Bindings, false).unwrap();
    let storage = InlineSchedulerStorage::<COUNT, 8>::new(prepared.image()).unwrap();
    let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
    let mut gate =
        DeterministicGate::<2, 8>::new(machine.image().reborrow(), profile().epoch).unwrap();
    // Finish modal initialization before measuring selection work.
    while machine.modal.is_some() {
        assert!(matches!(
            machine.advance(&mut gate).unwrap(),
            Transition::Continue
        ));
    }
    for (position, &index) in indices.iter().enumerate() {
        let budget = if position == 0 { 32 + indices.len() } else { 4 };
        let invocation = (0..budget)
            .find_map(|_| match machine.advance(&mut gate).unwrap() {
                Transition::Dispatch(invocation) => Some(invocation),
                _ => None,
            })
            .expect("readiness selection repeatedly scanned unrelated reaction rows");
        assert_eq!(invocation.reaction(), ReactionIndex::new(index));
        machine
            .complete(
                invocation,
                crate::execution::invocation::InvocationReport {
                    actual: crate::execution::invocation::ActualInvocation::Body,
                    effect: crate::sched::effects::OutputOutcome::NotReported,
                    commands: &mut [],
                },
            )
            .unwrap();
    }
}

/// Repeated selection preserves dependency, priority, and index order within shrinking bounds.
#[test]
fn readiness_bounds_preserve_rank_and_later_lower_index_readiness() {
    use crate::execution::invocation::{ActualInvocation, InvocationReport};
    use boomerang_runtime_types::image::{
        ActionImage, ActionSlotIndex, ActionTiming, EnclaveImage, LevelReactionImage,
        ReactionImage, ReactorIndex, ScopeIndex, StorageBounds,
    };
    let levels = [1, 0, 0, 1, 0, 0, 0, 0];
    let priorities = [0, 5, 1, 0, 1, 5, 1, 0];
    let reactions: [_; 8] = core::array::from_fn(|i| {
        ReactionImage::new(
            ReactorIndex::new(0),
            ScopeIndex::new(0),
            levels[i],
            BindingSlotIndex::new(1),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
        )
    });
    let policies: [_; 8] =
        core::array::from_fn(|i| boomerang_runtime_types::image::ReactionPolicyImage {
            priority: priorities[i],
            ..POLICY
        });
    let dependants = [SliceRange::new(0, 1); 8];
    // An equal-rank pair starts ready. Later events introduce a lower scheduling rank.
    let triggers = [
        LevelReactionImage::new(0, ReactionIndex::new(4)),
        LevelReactionImage::new(0, ReactionIndex::new(6)),
    ];
    let actions = [ActionImage::new(
        ScopeIndex::new(0),
        ActionSlotIndex::new(0),
        ActionTiming::Timer { period_nanos: None },
        SliceRange::new(0, 2),
        None,
    )];
    let bounds = StorageBounds::new(1, 8, 1, 0, 0, 0);
    let view = LocalScheduleView::new(
        EnclaveImageView::new(EnclaveImage {
            reactions: TinyMapRef::from_slice(&reactions),
            reaction_triggers: &triggers,
            actions: TinyMapRef::from_slice(&actions),
            storage_bounds: &bounds,
            ..IMAGE.clone()
        })
        .unwrap(),
        LocalScheduleImage {
            reactions: TinyMapRef::from_slice(&policies),
            reaction_dependants: TinyMapRef::from_slice(&dependants),
            ..LOCAL
        },
    )
    .unwrap();
    let prepared = Prepared::new(view, profile(), &Bindings, false).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(prepared.image()).unwrap();
    let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
    let expected = [4, 7, 2, 6, 1, 5, 0, 3];
    for (position, index) in expected.into_iter().enumerate() {
        let invocation = loop {
            if let Transition::Dispatch(i) = machine.advance_work().unwrap() {
                break i;
            }
        };
        assert_eq!(invocation.reaction(), ReactionIndex::new(index));
        if position == 0 {
            let tag = invocation.tag();
            for i in [0, 1, 2, 3, 5, 7] {
                let sequence = machine.next_sequence().unwrap();
                machine
                    .storage
                    .parts()
                    .events
                    .push(Event {
                        tag,
                        sequence,
                        target: EventTarget::Reaction {
                            reaction: ReactionIndex::new(i),
                            input: None,
                        },
                        payload: None,
                        suspended: None,
                        modal_revision: machine.modal_revision,
                    })
                    .unwrap();
            }
        }
        machine
            .complete(
                invocation,
                InvocationReport {
                    actual: ActualInvocation::Body,
                    effect: crate::sched::effects::OutputOutcome::NotReported,
                    commands: &mut [],
                },
            )
            .unwrap();
    }
    assert_eq!(machine.executed_invocations(), 8);
}

/// The public lifecycle callbacks cannot read the implicit action as a timer.
/// Check its presence at dispatch, including shutdown after leaving the mode.
#[test]
fn modal_lifecycle_inputs_are_present_at_dispatch() {
    use boomerang_runtime_types::image::{LifecycleReactionImage, ScopeImage};
    let mut raw = modal_images::modal(TransitionKind::History);
    let mut scopes = raw.scopes.as_slice().to_vec();
    for (row, range) in scopes[1..]
        .iter_mut()
        .zip([SliceRange::new(0, 1), SliceRange::new(1, 0)])
    {
        *row = ScopeImage::new(
            row.parent(),
            row.reactor(),
            row.mode(),
            row.descendants(),
            row.logical_actions(),
            row.timer_startups(),
            row.reset_reactions(),
            range,
            range,
        );
    }
    let callback = ReactionIndex::new(2);
    let input = ActionIndex::new(2);
    let mut reactions = raw.reactions.as_slice().to_vec();
    let row = &reactions[2];
    reactions[2] = boomerang_runtime_types::image::ReactionImage::new(
        row.reactor(),
        row.scope(),
        row.dependency_level(),
        row.binding(),
        row.use_ports(),
        row.effect_ports(),
        SliceRange::new(0, 1),
        row.enabled_modes(),
    );
    let actions = [input];
    raw.reactions = TinyMapRef::from_slice(&reactions);
    raw.reaction_actions = &actions;
    let entries = [LifecycleReactionImage::new(
        LevelReactionImage::new(0, callback),
        input,
    )];
    raw.scopes = TinyMapRef::from_slice(&scopes);
    raw.scope_startup_reactions = &entries;
    raw.scope_shutdown_reactions = &entries;
    let policies = [POLICY; 3];
    let ranges = [SliceRange::new(0, 1); 3];
    let view = LocalScheduleView::new(
        EnclaveImageView::new(raw).unwrap(),
        LocalScheduleImage {
            reactions: TinyMapRef::from_slice(&policies),
            action_dependants: TinyMapRef::from_slice(&ranges),
            reaction_dependants: TinyMapRef::from_slice(&ranges),
            ..LOCAL
        },
    )
    .unwrap();
    let options = crate::execution::setup::ExecutionProfile {
        physical_mapping: true,
        ..profile()
    };
    let mut gate = DeterministicGate::<8, 8>::new(view.reborrow(), options.epoch).unwrap();
    let prepared = Prepared::new(view, options, &Registry, false).unwrap();
    let mut storage = InlineSchedulerStorage::<8, 8>::new(prepared.image()).unwrap();
    storage.parts().reactors[ReactorIndex::new(0)].mode = Some(ModeIndex::new(1));
    let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
    for (action, ns) in [(1, 1), (0, 2), (0, 5)] {
        machine
            .enqueue(
                ActionIndex::new(action),
                Tag::new(Duration::from_nanos(ns), 0),
                None,
            )
            .unwrap();
    }
    // Leave the mode at 2 ns. Ordinary work advances to 5 ns before idle
    // shutdown, but a schedule in the exited mode still uses its frozen clock.
    machine.set_idle_policy(IdlePolicy::StopWhenIdle).unwrap();
    let mut pool = PayloadPool::new(
        options.epoch,
        inline_table::<PayloadSlot, _, 1>(1, |_| Slot::default()).unwrap(),
    )
    .unwrap();
    let mut released = None;
    let mut ended = false;
    let mut seen = std::vec::Vec::new();
    for _ in 0..2048 {
        let ticket = match machine.advance(&mut gate).unwrap() {
            Transition::Dispatch(ticket) => ticket,
            Transition::Terminal(Terminal::Idle) => {
                ended = true;
                break;
            }
            Transition::Release(payload) => {
                assert!(released.replace(pool.take(payload).unwrap()).is_none());
                continue;
            }
            Transition::Continue | Transition::Pending(_) => continue,
            _ => panic!("unexpected lifecycle handoff"),
        };
        let mut commands = [None];
        let effect = if ticket.reaction() == callback {
            assert!(machine.action_present(input, ticket.tag()));
            seen.push(ticket.tag());
            if seen.len() == 2 {
                commands[0] = Some(Command::Schedule {
                    action: input,
                    delay: Duration::ZERO,
                    payload: Some(pool.insert(42).unwrap()),
                });
            }
            OutputOutcome::NotReported
        } else {
            let reaction = &machine.image().enclave().reactions()[ticket.reaction()];
            commands[0] = Some(Command::Mode(reaction.mode_effect().unwrap()));
            OutputOutcome::NotReported
        };
        machine
            .complete(
                ticket,
                InvocationReport {
                    actual: ActualInvocation::Body,
                    effect,
                    commands: &mut commands,
                },
            )
            .unwrap();
    }
    assert!(ended);
    assert_eq!(released, Some(42));
    assert_eq!(
        seen,
        [
            Tag::new(Duration::from_nanos(1), 1),
            Tag::new(Duration::from_nanos(5), 1)
        ]
    );
}

/// Supplied inactive readiness survives selection until a history transition activates its scope.
#[test]
fn initial_inactive_readiness_survives_history_activation() {
    use crate::execution::invocation::{ActualInvocation, Command, InvocationReport};
    let policies = [POLICY; 3];
    let ranges = [SliceRange::new(0, 1); 3];
    let view = LocalScheduleView::new(
        EnclaveImageView::new(modal_images::modal(TransitionKind::History)).unwrap(),
        LocalScheduleImage {
            reactions: TinyMapRef::from_slice(&policies),
            action_dependants: TinyMapRef::from_slice(&ranges),
            reaction_dependants: TinyMapRef::from_slice(&ranges),
            ..LOCAL
        },
    )
    .unwrap();
    let options = crate::execution::setup::ExecutionProfile {
        physical_mapping: true,
        ..profile()
    };
    let prepared = Prepared::new(view, options, &Registry, false).unwrap();
    let mut storage = InlineSchedulerStorage::<8, 8>::new(prepared.image()).unwrap();
    storage.parts().reactors[ReactorIndex::new(0)].mode = Some(ModeIndex::new(1));
    storage.parts().reactions[ReactionIndex::new(2)].ready = true;
    let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
    let tag = Tag::new(Duration::from_nanos(10), 0);
    machine.enqueue(ActionIndex::new(1), tag, None).unwrap();
    let invocation = loop {
        if let Transition::Dispatch(i) = machine.advance_work().unwrap() {
            break i;
        }
    };
    assert_eq!(invocation.reaction(), ReactionIndex::new(1));
    let mut commands = [Some(Command::Mode(ModeEffectImage {
        target: ModeIndex::new(0),
        transition: TransitionKind::History,
    }))];
    machine
        .complete(
            invocation,
            InvocationReport {
                actual: ActualInvocation::Body,
                effect: crate::sched::effects::OutputOutcome::NotReported,
                commands: &mut commands,
            },
        )
        .unwrap();
    let next = (0..512)
        .find_map(|_| match machine.advance_work().unwrap() {
            Transition::Dispatch(i) => Some(i),
            _ => None,
        })
        .expect("history activation lost supplied inactive readiness");
    assert_eq!(next.reaction(), ReactionIndex::new(2));
    assert_eq!(next.tag(), tag);
}

/// Inclusive typed bounds retain the largest key without requiring a one-past key.
#[test]
fn readiness_bounds_represent_iterator_exhaustion() {
    let last = ReactionIndex::from(<ReactionIndex as tinymap::Key>::MAX_LEN - 1);
    let mut selection = Selection::default();
    selection.include((last, last), Some((0, 0)));
    let retained = selection.begin_scan();
    assert_eq!(retained.rows, Some((last, last)));
    let mut keys = Keys::inclusive(last, last);
    assert_eq!(keys.next(), Some(last));
    assert_eq!(keys.next(), None);
    assert_eq!(selection.begin_scan().rows, None);
}

/// Cleanup releases the final action before the empty port table completes the tag.
#[test]
fn typed_cleanup_releases_the_final_action_once() {
    for authored_stop in [false, true] {
        let prepared = Prepared::new(local(), profile(), &Bindings, false).unwrap();
        let storage = InlineSchedulerStorage::<8, 8>::new(prepared.image()).unwrap();
        let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
        let mut pool = PayloadPool::new(
            ExecutionEpoch(1),
            inline_table::<PayloadSlot, _, 1>(1, |_| Slot::default()).unwrap(),
        )
        .unwrap();
        machine.modal = None;
        machine.storage.parts().scopes[ScopeIndex::new(0)].active = true;
        machine.phase = Phase::Work;
        machine
            .enqueue(
                ActionIndex::new(0),
                Tag::ZERO,
                Some(pool.insert(9_u8).unwrap()),
            )
            .unwrap();
        assert!(matches!(
            machine
                .unit(None, &mut StepOutput(None), None::<&mut ()>, &mut 0)
                .unwrap(),
            WorkResult::Progress
        ));
        machine.step_selection(Keys::empty(), true, None).unwrap();
        let mut gate = DeterministicGate::<2, 8>::new(local(), ExecutionEpoch(1)).unwrap();
        // The first unit checks admission. A pending authored stop gets its own handoff.
        assert!(matches!(
            machine.advance(&mut gate).unwrap(),
            Transition::Continue
        ));
        if authored_stop {
            machine.lifecycle.authored = Some(StopRequest::Abort);
            assert!(matches!(
                machine.advance(&mut gate).unwrap(),
                Transition::Continue
            ));
            assert_eq!(machine.lifecycle.authored.take(), Some(StopRequest::Abort));
        }
        let Transition::Release(payload) = machine.advance(&mut gate).unwrap() else {
            panic!("final action was not released");
        };
        assert_eq!(pool.take(payload), Ok(9));
        if authored_stop {
            // The authored handoff restarts ingress before cleanup resumes.
            assert!(matches!(
                machine.advance(&mut gate).unwrap(),
                Transition::Continue
            ));
        }
        assert!(matches!(
            machine.advance(&mut gate).unwrap(),
            Transition::Continue
        ));
        assert!(matches!(machine.phase, Phase::CleanPorts(_)));
        assert!(matches!(
            machine.advance(&mut gate).unwrap(),
            Transition::Continue
        ));
        assert!(matches!(machine.phase, Phase::Work));
        assert_eq!(machine.current, None);
        assert!(machine.release.is_none());

        // A later empty range reaches port cleanup without inspecting an action row.
        machine.step_selection(Keys::empty(), true, None).unwrap();
        assert!(matches!(
            machine
                .unit(None, &mut StepOutput(None), None::<&mut ()>, &mut 0)
                .unwrap(),
            WorkResult::Progress
        ));
        assert!(matches!(machine.phase, Phase::CleanPorts(_)));
    }
}

/// Empty work and admission tables complete bounded initialization and graceful cleanup.
#[test]
fn empty_work_tables_reach_idle_termination() {
    use boomerang_runtime_types::image::{EnclaveImage, StorageBounds};
    let bounds = StorageBounds::new(1, 0, 0, 0, 0, 0);
    let image = EnclaveImageView::new(EnclaveImage {
        actions: TinyMapRef::from_slice(&[]),
        reactions: TinyMapRef::from_slice(&[]),
        reaction_triggers: &[],
        timer_startup_actions: &[],
        storage_bounds: &bounds,
        ..IMAGE.clone()
    })
    .unwrap();
    let view = LocalScheduleView::new(
        image,
        LocalScheduleImage {
            reactions: TinyMapRef::from_slice(&[]),
            action_dependants: TinyMapRef::from_slice(&[]),
            reaction_dependants: TinyMapRef::from_slice(&[]),
            dependants: &[],
            capacities: boomerang_runtime_types::image::LocalCapacityImage {
                admissions: 0,
                ..CAPACITIES
            },
        },
    )
    .unwrap();
    let mut gate = DeterministicGate::<0, 1>::new(view.reborrow(), profile().epoch).unwrap();
    let prepared = Prepared::new(view, profile(), &Bindings, false).unwrap();
    let storage = InlineSchedulerStorage::<1, 8>::new(prepared.image()).unwrap();
    let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
    machine.set_idle_policy(IdlePolicy::StopWhenIdle).unwrap();
    gate.with(|state| *state.revision = 7);
    let terminal = (0..128)
        .find_map(|_| match machine.advance(&mut gate).unwrap() {
            Transition::Terminal(terminal) => Some(terminal),
            Transition::Continue | Transition::Pending(_) => None,
            _ => panic!("empty tables created application work"),
        })
        .expect("empty tables did not finish bounded cleanup");
    assert!(matches!(terminal, Terminal::Idle));
}

/// A completed stop-assignment cursor retains its tag instead of restarting at reactor zero.
#[test]
fn completed_stop_assignment_retains_its_candidate_tag() {
    let prepared = Prepared::new(local(), profile(), &Bindings, false).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(prepared.image()).unwrap();
    let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
    let mut gate =
        DeterministicGate::<2, 8>::new(machine.image().reborrow(), profile().epoch).unwrap();
    let tag = Tag::new(Duration::from_nanos(23), 0);
    machine.lifecycle.assign = Some((Keys::empty(), tag));
    machine
        .step_stop_request(
            &mut gate,
            StopRequest::Graceful {
                delay: Duration::ZERO,
            },
        )
        .unwrap();
    assert_eq!(machine.lifecycle.assign, None);
    assert_eq!(machine.lifecycle.stop, Some(tag));
    gate.with(|state| assert!(*state.closed));
}

/// An immediate retry and permission to sleep can have the same prerequisites.
#[cfg(feature = "diagnostics")]
#[test]
fn wake_registration_changes_are_visible_with_unchanged_prerequisites() {
    use crate::{
        diagnostics::{Diagnostics, Event},
        execution::{driver::DriverStep, failure::WaitRegistration},
    };
    use core::cell::Cell;
    std::thread_local! {static REPORTS:Cell<u32>=const{Cell::new(0)};}
    let prepared = Prepared::new(local(), profile(), &Bindings, false).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(prepared.image()).unwrap();
    let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
    machine.diagnostics = Diagnostics::new(1, |_, _, _, event| {
        if matches!(event, Event::Wait(..)) {
            REPORTS.with(|count| count.set(count.get() + 1));
        }
    });
    for registration in [
        WaitRegistration::Ready,
        WaitRegistration::Armed,
        WaitRegistration::Armed,
    ] {
        machine.record_step(&Ok(DriverStep::Pending {
            wait: WaitSet {
                input: true,
                ..Default::default()
            },
            registration,
        }));
    }
    assert_eq!(REPORTS.with(Cell::get), 2);
}
