//! Modal history and reset tests over explicit compiled scope relationships.
//!
//! The traces exercise residual time, nested initial-mode restoration, physical actions, and move-only values.
//! Equivalent inline and borrowed storage cases check that storage selection does not change modal behavior.
use crate::execution::invocation::{ActualInvocation, Command, InvocationReport};
use crate::sched::effects::{DirectOutcome, NoDeferred, OutputOutcome};
use crate::storage::scheduler::{
    BorrowedSchedulerStorage, EventHeap, EventQueue, InlineSchedulerStorage, Journal,
    SchedulerBacking, SchedulerStorage,
};
use crate::{
    execution::setup::Prepared,
    sched::{machine::*, work::*},
    test_support::{images::*, modal_images},
    time::Tag,
};
use core::time::Duration;
/// Verifies that same mode reset has one restarted stream.
#[test]
fn same_mode_reset_has_one_restarted_stream() {
    let image =
        boomerang_runtime_types::image::EnclaveImageView::new(modal_images::periodic()).unwrap();
    let local = boomerang_runtime_types::image::LocalScheduleView::new(image, LOCAL).unwrap();
    let prepared = Prepared::new(local, profile(), &Bindings, false).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(prepared.image()).unwrap();
    let machine = Machine::new(prepared, storage, NoDeferred).unwrap();
    periodic_trace(machine);
}
/// Checks the reused periodic-reset trace through the selected concrete storage implementation.
fn periodic_trace<S: SchedulerStorage>(mut machine: Machine<'_, S, NoDeferred>) {
    for (index, time) in [5, 10, 12].into_iter().enumerate() {
        let ticket = (0..1000)
            .find_map(|_| match machine.advance_work().unwrap() {
                Transition::Dispatch(i) => Some(i),
                _ => None,
            })
            .expect("modal dispatch did not progress");
        assert_eq!(ticket.tag(), Tag::new(Duration::from_nanos(time), 0));
        let mut commands = [if index == 0 {
            Some(Command::Mode(
                boomerang_runtime_types::image::ModeEffectImage {
                    target: boomerang_runtime_types::image::ModeIndex::new(0),
                    transition: boomerang_runtime_types::image::TransitionKind::Reset,
                },
            ))
        } else {
            None
        }];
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

/// Runs the shared history or reset scenario with move-only payload ownership.
fn modal_case(kind: boomerang_runtime_types::image::TransitionKind, schedule_after: bool) {
    use boomerang_runtime_types::image::*;
    use tinymap::{SliceRange, TinyMapRef};
    /// Test binding registry for the modal descriptor's declared callback kinds.
    struct Registry<'a>(
        #[doc = "Borrowed descriptor that supplies the expected callback kinds."]
        &'a EnclaveImage<'a>,
    );
    impl crate::execution::setup::BindingRegistry for Registry<'_> {
        /// Returns the callback kind declared by the modal fixture descriptor.
        fn kind(&self, slot: BindingSlotIndex) -> Option<BindingKind> {
            self.0.required_bindings.get(slot).map(|r| r.kind())
        }
    }
    let mut image = modal_images::modal(kind);
    let empty = SliceRange::new(0, 0);
    let reactions = [
        ReactionImage::new(
            ReactorIndex::new(0),
            ScopeIndex::new(0),
            0,
            BindingSlotIndex::new(1),
            empty,
            empty,
            SliceRange::new(0, 1),
            SliceRange::new(0, 0),
        )
        .with_mode_effect(
            image.reactions[ReactionIndex::new(0)]
                .mode_effect()
                .unwrap(),
        ),
        ReactionImage::new(
            ReactorIndex::new(0),
            ScopeIndex::new(0),
            0,
            BindingSlotIndex::new(2),
            empty,
            empty,
            SliceRange::new(1, 0),
            SliceRange::new(0, 0),
        )
        .with_mode_effect(
            image.reactions[ReactionIndex::new(1)]
                .mode_effect()
                .unwrap(),
        ),
        ReactionImage::new(
            ReactorIndex::new(0),
            ScopeIndex::new(1),
            0,
            BindingSlotIndex::new(3),
            empty,
            empty,
            SliceRange::new(1, 0),
            SliceRange::new(0, 1),
        )
        .with_external_effect(true),
    ];
    let references = [ActionIndex::new(2)];
    image.reactions = TinyMapRef::from_slice(&reactions);
    image.reaction_actions = &references;
    let policies = [POLICY; 3];
    let ranges = [SliceRange::new(0, 1); 3];
    let checked = LocalScheduleView::new(
        EnclaveImageView::new(image.clone()).unwrap(),
        LocalScheduleImage {
            reactions: TinyMapRef::from_slice(&policies),
            action_dependants: TinyMapRef::from_slice(&ranges),
            reaction_dependants: TinyMapRef::from_slice(&ranges),
            ..LOCAL
        },
    )
    .unwrap();
    let prepared = Prepared::new(
        checked,
        crate::execution::setup::ExecutionProfile {
            physical_mapping: true,
            ..profile()
        },
        &Registry(&image),
        false,
    )
    .unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(prepared.image()).unwrap();
    let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
    let slots = crate::storage::inline_table::<crate::storage::PayloadSlot, _, 1>(1, |_| {
        crate::storage::Slot::default()
    })
    .unwrap();
    let mut pool = crate::storage::PayloadPool::new(crate::time::ExecutionEpoch(1), slots).unwrap();
    let mut payload = Some(pool.insert(std::boxed::Box::new(23)).unwrap());
    for (sequence, action, time) in [(0, 0, 3), (1, 1, 10), (2, 2, 8)] {
        if schedule_after && action == 2 {
            continue;
        }
        machine
            .storage
            .parts()
            .events
            .push(Event {
                tag: Tag::new(Duration::from_nanos(time), 0),
                sequence,
                target: EventTarget::Action(ActionIndex::new(action)),
                modal_revision: 0,
                payload: if action == 2 { payload.take() } else { None },
                suspended: None,
            })
            .unwrap();
    }
    let mut trace = std::vec::Vec::new();
    let mut releases = 0;
    for _ in 0..5000 {
        match machine.advance_work().unwrap() {
            Transition::Dispatch(ticket) => {
                let reaction = ticket.reaction();
                trace.push((reaction.as_u32(), ticket.tag()));
                if reaction == ReactionIndex::new(2) && kind == TransitionKind::History {
                    assert_eq!(
                        **pool
                            .get(machine.action_value(ActionIndex::new(2)).unwrap())
                            .unwrap(),
                        23
                    );
                }
                let mut commands = [
                    image.reactions[reaction].mode_effect().map(Command::Mode),
                    if schedule_after && reaction == ReactionIndex::new(0) {
                        Some(Command::Schedule {
                            action: ActionIndex::new(2),
                            delay: Duration::from_nanos(2),
                            payload: payload.take(),
                        })
                    } else {
                        None
                    },
                ];
                machine
                    .complete(
                        ticket,
                        InvocationReport {
                            actual: ActualInvocation::Body,
                            effect: if reaction == ReactionIndex::new(2) {
                                OutputOutcome::Direct(DirectOutcome::Unchanged)
                            } else {
                                OutputOutcome::NotReported
                            },
                            commands: &mut commands,
                        },
                    )
                    .unwrap();
            }
            Transition::Release(payload) => {
                assert_eq!(*pool.take(payload).unwrap(), 23);
                releases += 1;
            }
            Transition::Pending(_) => break,
            _ => {}
        }
    }
    assert_eq!(trace[0], (0, Tag::new(Duration::from_nanos(3), 0)));
    assert_eq!(trace[1], (1, Tag::new(Duration::from_nanos(10), 0)));
    assert_eq!(
        trace[2],
        (
            2,
            if kind == TransitionKind::History {
                Tag::new(
                    Duration::from_nanos(if schedule_after { 12 } else { 15 }),
                    0,
                )
            } else {
                Tag::new(Duration::from_nanos(10), 1)
            }
        )
    );
    assert_eq!(trace.len(), 3);
    assert_eq!(releases, 1);
}
/// Verifies that history retains move only values and residual delay.
#[test]
fn history_retains_move_only_values_and_residual_delay() {
    modal_case(
        boomerang_runtime_types::image::TransitionKind::History,
        false,
    );
}
/// Verifies that reset discards each retained value once.
#[test]
fn reset_discards_each_retained_value_once() {
    modal_case(boomerang_runtime_types::image::TransitionKind::Reset, false);
}
/// Verifies that a forged mode effect cannot change the canonical mode.
#[test]
fn a_forged_mode_effect_cannot_change_the_canonical_mode() {
    use boomerang_runtime_types::image::*;
    let image = EnclaveImageView::new(modal_images::periodic()).unwrap();
    let local = LocalScheduleView::new(image, LOCAL).unwrap();
    let prepared = Prepared::new(local, profile(), &Bindings, false).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(prepared.image()).unwrap();
    let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
    let ticket = (0..1000)
        .find_map(|_| match machine.advance_work().unwrap() {
            Transition::Dispatch(i) => Some(i),
            _ => None,
        })
        .unwrap();
    let mut commands = [Some(Command::Mode(ModeEffectImage {
        target: ModeIndex::new(1),
        transition: TransitionKind::Reset,
    }))];
    assert_eq!(
        machine.complete(
            ticket,
            InvocationReport {
                actual: ActualInvocation::Body,
                effect: OutputOutcome::NotReported,
                commands: &mut commands
            }
        ),
        Err(crate::error::ExecutionError::Invocation)
    );
    assert_eq!(
        machine.storage.parts().reactors[ReactorIndex::new(0)].mode,
        Some(ModeIndex::new(0))
    );
}

/// Verifies that borrowed storage preserves the same periodic reset trace.
#[test]
fn borrowed_storage_preserves_the_same_periodic_reset_trace() {
    use boomerang_runtime_types::image::*;
    use core::mem::MaybeUninit;
    let image = EnclaveImageView::new(modal_images::periodic()).unwrap();
    let image = LocalScheduleView::new(image, LOCAL).unwrap();
    let prepared = Prepared::new(image, profile(), &Bindings, false).unwrap();
    let mut reactors = [const { MaybeUninit::uninit() }; 1];
    let mut actions = [const { MaybeUninit::uninit() }; 1];
    let mut ports = [];
    let mut modes = [const { MaybeUninit::uninit() }; 2];
    let mut scopes = [const { MaybeUninit::uninit() }; 3];
    let mut reactions = [const { MaybeUninit::uninit() }; 1];
    let mut invocations = [const { MaybeUninit::uninit() }; 1];
    let mut events = EventHeap::<8>::default();
    let mut commands = Journal::<8>::default();
    let storage = BorrowedSchedulerStorage::new(
        prepared.image(),
        SchedulerBacking {
            invocations: &mut invocations,
            reactors: &mut reactors,
            actions: &mut actions,
            ports: &mut ports,
            modes: &mut modes,
            scopes: &mut scopes,
            reactions: &mut reactions,
            events: &mut events,
            commands: &mut commands,
        },
    )
    .unwrap();
    periodic_trace(Machine::new(prepared, storage, NoDeferred).unwrap());
}

/// Verifies that history preserves residual microsteps.
#[test]
fn history_preserves_residual_microsteps() {
    let tag = |time, step| Tag::new(Duration::from_nanos(time), step);
    assert_eq!(
        super::history_tag(tag(7, 5), tag(7, 2), tag(10, 4)),
        Ok(tag(10, 7))
    );
}
/// Verifies that history overflow keeps the event in canonical storage.
#[test]
fn history_overflow_keeps_the_event_in_canonical_storage() {
    use super::{ModalStep, ModalWork};
    use boomerang_runtime_types::image::*;
    use tinymap::{SliceRange, TinyMapRef};
    let raw = modal_images::modal(TransitionKind::History);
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
    let mut storage = InlineSchedulerStorage::<8, 8>::new(&view).unwrap();
    storage.parts().reactors[ReactorIndex::new(0)].mode = Some(ModeIndex::new(1));
    let slots = crate::storage::inline_table::<crate::storage::PayloadSlot, _, 1>(1, |_| {
        crate::storage::Slot::default()
    })
    .unwrap();
    let mut pool = crate::storage::PayloadPool::new(crate::time::ExecutionEpoch(1), slots).unwrap();
    storage
        .parts()
        .events
        .push(Event {
            tag: Tag::new(Duration::MAX, 0),
            sequence: 1,
            target: EventTarget::Action(ActionIndex::new(2)),
            modal_revision: 0,
            payload: Some(pool.insert(31).unwrap()),
            suspended: Some(Tag::ZERO),
        })
        .unwrap();
    let effect = ModeEffectImage {
        target: ModeIndex::new(0),
        transition: TransitionKind::History,
    };
    let reaction = ReactionIndex::new(1);
    let now = Tag::new(Duration::from_nanos(1), 0);
    let mut preview = super::ModalPreview::new(effect, 1);
    assert_eq!(
        preview.transition(&view, &storage.parts(), reaction, now, 0),
        Err(crate::error::ExecutionError::Timing)
    );
    let mut work = ModalWork::transition(effect, reaction, now, 1);
    let mut failed = false;
    for _ in 0..1000 {
        match work.unit(&view, &mut storage.parts()) {
            Err(crate::error::ExecutionError::Timing) => {
                failed = true;
                break;
            }
            Ok(ModalStep::Reinsert(event)) => storage.parts().events.push(event).unwrap(),
            Ok(ModalStep::Finished) => break,
            _ => {}
        }
    }
    assert!(failed);
    assert_eq!(storage.parts().events.len(), 1);
    let event = storage.parts().events.pop().unwrap();
    assert_eq!(pool.take(event.payload.unwrap()), Ok(31));
}

/// Verifies that scheduling after deactivation preserves dormant ownership.
#[test]
fn scheduling_after_deactivation_preserves_dormant_ownership() {
    modal_case(
        boomerang_runtime_types::image::TransitionKind::History,
        true,
    );
}

/// Verifies that reset restores nested reactors to initial modes.
#[test]
fn reset_restores_nested_reactors_to_initial_modes() {
    nested_reset_case(false, true);
}

/// Rejects descendant modal work when its reactor already has committed finality.
#[test]
fn reset_rejects_committed_descendant_finality_before_mode_changes() {
    nested_reset_case(true, true);
}

/// Preserves independent finality for a descendant under another inactive mode.
#[test]
fn reset_accepts_finalized_descendants_outside_its_projection() {
    nested_reset_case(true, false);
}

/// Runs nested reset with affected or independently finalized descendant topology.
fn nested_reset_case(committed: bool, affected: bool) {
    use boomerang_runtime_types::image::*;
    use tinymap::{IndexSpan, SliceRange, TinyMapRef};
    let range = |start, len| SliceRange::new(start, len);
    let reactors = [
        ReactorImage::new(
            BindingSlotIndex::new(0),
            StateSlotIndex::new(0),
            ScopeIndex::new(0),
            IndexSpan::new(0, 2),
            Some(ModeIndex::new(0)),
            None,
        ),
        ReactorImage::new(
            BindingSlotIndex::new(0),
            StateSlotIndex::new(1),
            ScopeIndex::new(3),
            IndexSpan::new(2, 2),
            Some(ModeIndex::new(2)),
            None,
        ),
    ];
    let modes = [
        ModeImage::new(ReactorIndex::new(0), ScopeIndex::new(1)),
        ModeImage::new(ReactorIndex::new(0), ScopeIndex::new(2)),
        ModeImage::new(ReactorIndex::new(1), ScopeIndex::new(4)),
        ModeImage::new(ReactorIndex::new(1), ScopeIndex::new(5)),
    ];
    let scopes = core::array::from_fn::<_, 6, _>(|index| {
        let (parent, owner, mode, start, len) = match index {
            0 => (None, 0, None, 0, 6),
            1 => (Some(0), 0, Some(0), 6, if affected { 4 } else { 1 }),
            2 => (
                Some(0),
                0,
                Some(1),
                if affected { 10 } else { 7 },
                if affected { 1 } else { 4 },
            ),
            3 => (Some(if affected { 1 } else { 2 }), 1, None, 11, 3),
            4 => (Some(3), 1, Some(2), 14, 1),
            _ => (Some(3), 1, Some(3), 15, 1),
        };
        ScopeImage::new(
            parent.map(ScopeIndex::new),
            ReactorIndex::new(owner),
            mode.map(ModeIndex::new),
            range(start, len),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
        )
    });
    let descendants = if affected {
        [0, 1, 2, 3, 4, 5, 1, 3, 4, 5, 2, 3, 4, 5, 4, 5]
    } else {
        [0, 1, 2, 3, 4, 5, 1, 2, 3, 4, 5, 3, 4, 5, 4, 5]
    }
    .map(ScopeIndex::new);
    let reactions = [REACTIONS[0].clone().with_mode_effect(ModeEffectImage {
        target: ModeIndex::new(0),
        transition: TransitionKind::Reset,
    })];
    let bounds = StorageBounds::new(2, 1, 8, 0, 0, 0);
    let raw = EnclaveImage {
        reactors: TinyMapRef::from_slice(&reactors),
        reactions: TinyMapRef::from_slice(&reactions),
        modes: TinyMapRef::from_slice(&modes),
        scopes: TinyMapRef::from_slice(&scopes),
        scope_descendants: &descendants,
        storage_bounds: &bounds,
        ..IMAGE.clone()
    };
    let dependants = [ReactorIndex::new(0), ReactorIndex::new(1)];
    let ranges = [SliceRange::new(0, if affected { 2 } else { 1 })];
    let local = LocalScheduleView::new(
        EnclaveImageView::new(raw).unwrap(),
        LocalScheduleImage {
            action_dependants: TinyMapRef::from_slice(&ranges),
            reaction_dependants: TinyMapRef::from_slice(&ranges),
            dependants: &dependants,
            ..LOCAL
        },
    )
    .unwrap();
    let prepared = Prepared::new(local, profile(), &Bindings, false).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(prepared.image()).unwrap();
    let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
    let ticket = (0..1000)
        .find_map(|_| match machine.advance_work().unwrap() {
            Transition::Dispatch(i) => Some(i),
            _ => None,
        })
        .unwrap();
    machine.storage.parts().reactors[ReactorIndex::new(1)].mode = Some(ModeIndex::new(3));
    if committed {
        // The owner remains unfinalized. Only the descendant contradicts this transition.
        machine.storage.parts().reactors[ReactorIndex::new(1)].finality =
            Some(crate::time::ProgressBound::ThroughTag(ticket.tag));
    }
    let mut commands = [Some(Command::Mode(ModeEffectImage {
        target: ModeIndex::new(0),
        transition: TransitionKind::Reset,
    }))];
    let completed = machine.complete(
        ticket,
        InvocationReport {
            actual: ActualInvocation::Body,
            effect: OutputOutcome::NotReported,
            commands: &mut commands,
        },
    );
    if committed && affected {
        assert_eq!(completed, Err(crate::error::ExecutionError::Invocation));
        assert!(commands[0].is_some());
        assert_eq!(
            machine.storage.parts().reactors[ReactorIndex::new(1)].mode,
            Some(ModeIndex::new(3))
        );
        return;
    }
    completed.unwrap();
    for _ in 0..1000 {
        if matches!(machine.advance_work().unwrap(), Transition::Pending(_)) {
            break;
        }
    }
    let parts = machine.storage.parts();
    assert_eq!(
        parts.reactors[ReactorIndex::new(1)].mode,
        Some(ModeIndex::new(if affected { 2 } else { 3 }))
    );
    assert_eq!(parts.scopes[ScopeIndex::new(4)].active, affected);
    assert!(!parts.scopes[ScopeIndex::new(5)].active);
}

/// Verifies that physical actions keep physical time in an inactive scope.
#[test]
fn physical_actions_keep_physical_time_in_an_inactive_scope() {
    use boomerang_runtime_types::image::*;
    let current = Tag::new(Duration::from_nanos(10), 4);
    let scope = ScopeState {
        suspended_at: Some(Tag::new(Duration::from_nanos(3), 0)),
        ..ScopeState::default()
    };
    assert_eq!(
        super::action_base(
            &ActionTiming::Standard {
                domain: TimingDomain::Physical,
                min_delay_nanos: 0
            },
            &scope,
            current
        ),
        current
    );
}
