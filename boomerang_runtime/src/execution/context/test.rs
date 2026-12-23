//! Ownership and mixed-destination order checks use move-only values.
use super::*;
use core::cell::Cell;

#[test]
fn prepared_context_and_output_can_move_to_a_worker() {
    extern crate std;
    let mut staging = Staging::<u32, 3>::default();
    let mut slot = OutputSlot::default();
    let mut context = Context::new(Tag::ZERO, &mut staging);
    let mut output = OutputRef::new(&mut slot);
    let effect = ModeEffectImage {
        target: ModeIndex::new(0),
        transition: TransitionKind::History,
    };
    std::thread::scope(|scope| {
        scope
            .spawn(move || {
                let mut action = ActionRef::new(None, ActionIndex::new(0), |value| value);
                context.schedule_action(&mut action, 1, None).unwrap();
                context.set_output(&mut output, 2);
                ModeRef(effect).set(&mut context);
                assert!(!context.failed());
            })
            .join()
            .unwrap();
    });
    let (position, value) = slot.take().unwrap();
    staging
        .push(
            StagedCommand::Port {
                port: PortIndex::new(0),
                value,
            },
            Some(position),
        )
        .ok()
        .unwrap();
    let mut commands = staging.drain();
    assert!(matches!(
        commands.next(),
        Some(StagedCommand::Schedule { value: 1, .. })
    ));
    assert!(matches!(
        commands.next(),
        Some(StagedCommand::Port { value: 2, .. })
    ));
    assert!(matches!(commands.next(), Some(StagedCommand::Mode(value)) if value == effect));
    assert!(commands.next().is_none());
}

#[test]
fn partial_borrowed_drain_releases_remaining_values_before_journal_reuse() {
    /// Count each destruction outside callback execution.
    struct Owned<'a>(#[doc = "Shared destruction count."] &'a Cell<u32>);
    impl Drop for Owned<'_> {
        /// Count this owned value once.
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }
    let drops = Cell::new(0);
    let mut staging = Staging::<Owned<'_>, 2>::default();
    for _ in 0..2 {
        staging
            .push(
                StagedCommand::Port {
                    port: PortIndex::new(0),
                    value: Owned(&drops),
                },
                None,
            )
            .ok()
            .unwrap();
    }
    let mut commands = staging.drain();
    drop(commands.next().unwrap());
    assert_eq!(drops.get(), 1);
    drop(commands);
    assert_eq!(drops.get(), 2);
    staging
        .push(
            StagedCommand::Port {
                port: PortIndex::new(1),
                value: Owned(&drops),
            },
            None,
        )
        .ok()
        .unwrap();
    assert_eq!(staging.drain().count(), 1);
    assert_eq!(drops.get(), 3);
    assert_eq!(staging.drain().count(), 0);
}

#[test]
fn overwritten_and_cleared_outputs_preserve_order_and_destroy_each_value_once() {
    /// A move-only payload records each distinct destruction.
    struct Owned<'a> {
        /// Distinct payload identity.
        id: u32,
        /// Bit set exactly once when this identity receives destruction.
        drops: &'a Cell<u32>,
    }
    impl Drop for Owned<'_> {
        /// Detect duplicate destruction and record this payload.
        fn drop(&mut self) {
            let bit = 1 << self.id;
            assert_eq!(self.drops.get() & bit, 0);
            self.drops.set(self.drops.get() | bit);
        }
    }
    let drops = Cell::new(0);
    let value = |id| Owned { id, drops: &drops };
    let mut staging = Staging::<Owned<'_>, 4>::default();
    let mut published = OutputSlot::default();
    let mut cleared = OutputSlot::default();
    let mut context = Context::new(Tag::ZERO, &mut staging);
    let mut action = ActionRef::new(None, ActionIndex::new(0), |value| value);
    let mut published_ref = OutputRef::new(&mut published);
    let mut cleared_ref = OutputRef::new(&mut cleared);
    context
        .schedule_action(&mut action, value(0), None)
        .ok()
        .unwrap();
    context.set_output(&mut published_ref, value(1));
    context.set_output(&mut cleared_ref, value(2));
    ModeRef(ModeEffectImage {
        target: ModeIndex::new(0),
        transition: TransitionKind::Reset,
    })
    .set(&mut context);
    context.set_output(&mut published_ref, value(3));
    cleared_ref.clear();
    context
        .schedule_action(&mut action, value(4), None)
        .ok()
        .unwrap();
    assert!(!context.failed());
    assert_eq!(drops.get(), 0b00110);
    assert!(staging
        .collect_output(PortIndex::new(1), &mut cleared, |value| value)
        .is_ok());
    assert!(staging
        .collect_output(PortIndex::new(0), &mut published, |value| value)
        .is_ok());
    let mut commands = staging.into_commands();
    let first = commands.next().unwrap();
    assert!(matches!(&first, StagedCommand::Schedule { value, .. } if value.id == 0));
    drop(first);
    assert!(matches!(commands.next(), Some(StagedCommand::Mode(_))));
    let port = commands.next().unwrap();
    assert!(matches!(&port, StagedCommand::Port { value, .. } if value.id == 3));
    drop(port);
    assert_eq!(drops.get(), 0b01111);
    drop(commands);
    assert_eq!(drops.get(), 0b11111);
}

#[test]
fn exclusive_journal_preserves_interleaved_command_order() {
    let mut staging = Staging::<u32, 4>::default();
    let mut output = OutputSlot::default();
    let effect = ModeEffectImage {
        target: ModeIndex::new(0),
        transition: TransitionKind::History,
    };
    let mut context = Context::new(Tag::ZERO, &mut staging);
    let mut action = ActionRef::new(None, ActionIndex::new(0), |value| value);
    context.schedule_action(&mut action, 10, None).unwrap();
    context.set_output(&mut OutputRef::new(&mut output), 20);
    context.schedule_action(&mut action, 30, None).unwrap();
    ModeRef(effect).set(&mut context);
    assert!(!context.failed());
    let (position, value) = output.take().unwrap();
    staging
        .push(
            StagedCommand::Port {
                port: PortIndex::new(0),
                value,
            },
            Some(position),
        )
        .ok()
        .unwrap();
    let mut commands = staging.into_commands();
    assert!(matches!(
        commands.next(),
        Some(StagedCommand::Schedule { value: 10, .. })
    ));
    assert!(matches!(
        commands.next(),
        Some(StagedCommand::Port { value: 20, .. })
    ));
    assert!(matches!(
        commands.next(),
        Some(StagedCommand::Schedule { value: 30, .. })
    ));
    assert!(matches!(commands.next(), Some(StagedCommand::Mode(value)) if value == effect));
    assert!(commands.next().is_none());
}

#[test]
fn full_context_returns_the_unconverted_move_only_value() {
    struct Owned<'a>(&'a Cell<u32>);
    impl Drop for Owned<'_> {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }
    let drops = Cell::new(0);
    let conversions = Cell::new(0);
    let mut staging = Staging::<Owned<'_>, 1>::default();
    let mut context = Context::new(Tag::ZERO, &mut staging);
    let mut action = ActionRef::new(None, ActionIndex::new(0), |value| {
        conversions.set(conversions.get() + 1);
        value
    });
    assert!(context
        .schedule_action(&mut action, Owned(&drops), None)
        .is_ok());
    let (_, rejected) = context
        .schedule_action(&mut action, Owned(&drops), None)
        .err()
        .unwrap();
    assert!(context.failed());
    assert_eq!(conversions.get(), 1);
    assert_eq!(drops.get(), 0);
    drop(rejected);
    assert_eq!(drops.get(), 1);
    drop(staging);
    assert_eq!(drops.get(), 2);
}

#[test]
fn zero_capacity_preserves_rejected_action_and_marks_mode_failure() {
    let mut staging = Staging::<u32, 0>::default();
    let mut context = Context::new(Tag::ZERO, &mut staging);
    let mut action = ActionRef::new(None, ActionIndex::new(0), |value| value);
    assert_eq!(
        context.schedule_action(&mut action, 42, None),
        Err((
            ExecutionError::Capacity {
                resource: "callback staging"
            },
            42
        ))
    );
    ModeRef(ModeEffectImage {
        target: ModeIndex::new(0),
        transition: TransitionKind::Reset,
    })
    .set(&mut context);
    assert!(context.failed());
    assert!(staging.into_commands().next().is_none());
}

#[test]
fn mixed_outputs_preserve_issue_order_and_return_rejected_values() {
    let mut staging = Staging::<u32, 2>::default();
    let mut output = OutputSlot::default();
    Context::new(Tag::ZERO, &mut staging).set_output(&mut OutputRef::new(&mut output), 7);
    staging
        .push(
            StagedCommand::Schedule {
                action: ActionIndex::new(0),
                delay: Duration::ZERO,
                value: 8,
            },
            None,
        )
        .ok()
        .unwrap();
    let (order, value) = output.take().unwrap();
    staging
        .push(
            StagedCommand::Port {
                port: PortIndex::new(0),
                value,
            },
            Some(order),
        )
        .ok()
        .unwrap();
    let rejected = staging
        .push(
            StagedCommand::Port {
                port: PortIndex::new(1),
                value: 9,
            },
            None,
        )
        .err()
        .unwrap();
    assert!(matches!(rejected, StagedCommand::Port { value: 9, .. }));
    let mut commands = staging.into_commands();
    assert!(matches!(
        commands.next(),
        Some(StagedCommand::Port { value: 7, .. })
    ));
    assert!(matches!(
        commands.next(),
        Some(StagedCommand::Schedule { value: 8, .. })
    ));
}

#[test]
fn exhausted_staging_returns_move_only_ownership() {
    /// A move-only value records destruction outside the staging borrow.
    struct Owned<'a>(&'a Cell<u32>);
    impl Drop for Owned<'_> {
        /// Count each owned value once.
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }
    let drops = Cell::new(0);
    let mut staging = Staging::<Owned<'_>, 1>::default();
    staging
        .push(
            StagedCommand::Port {
                port: PortIndex::new(0),
                value: Owned(&drops),
            },
            None,
        )
        .ok()
        .unwrap();
    let rejected_command = staging
        .push(
            StagedCommand::Port {
                port: PortIndex::new(1),
                value: Owned(&drops),
            },
            None,
        )
        .err()
        .unwrap();
    let mut output = OutputSlot::default();
    Context::new(Tag::ZERO, &mut staging)
        .set_output(&mut OutputRef::new(&mut output), Owned(&drops));
    let rejected_output = staging
        .collect_output(PortIndex::new(1), &mut output, |value| value)
        .err()
        .unwrap();
    assert_eq!(drops.get(), 0);
    drop(rejected_command);
    drop(rejected_output);
    assert_eq!(drops.get(), 2);
    drop(staging);
    assert_eq!(drops.get(), 3);
}

#[test]
fn output_publication_records_the_call_instead_of_reference_access() {
    let mut staging = Staging::<u32, 2>::default();
    let mut output = OutputSlot::default();
    let mut reference = OutputRef::new(&mut output);
    let mut context = Context::new(Tag::ZERO, &mut staging);
    let mut action = ActionRef::new(None, ActionIndex::new(0), |value| value);
    context.schedule_action(&mut action, 1, None).unwrap();
    context.set_output(&mut reference, 2);
    assert_eq!(reference.as_ref(), Some(&2));
    let (position, value) = output.take().unwrap();
    staging
        .push(
            StagedCommand::Port {
                port: PortIndex::new(0),
                value,
            },
            Some(position),
        )
        .ok()
        .unwrap();
    let mut commands = staging.into_commands();
    assert!(matches!(
        commands.next(),
        Some(StagedCommand::Schedule { value: 1, .. })
    ));
    assert!(matches!(
        commands.next(),
        Some(StagedCommand::Port { value: 2, .. })
    ));
}

#[test]
fn output_reads_borrow_the_existing_value_until_publication() {
    let existing = 5;
    let mut slot = OutputSlot::default();
    let mut staging = Staging::<u32, 1>::default();
    let mut context = Context::new(Tag::ZERO, &mut staging);
    let mut output = OutputRef::with_input(&mut slot, Some(&existing));
    assert_eq!(output.as_ref(), Some(&5));
    context.set_output(&mut output, 7);
    assert_eq!(output.as_ref(), Some(&7));
    output.clear();
    assert_eq!(output.as_ref(), Some(&5));
    assert!(slot.take().is_none());
}

#[test]
fn authored_stop_preserves_journal_order_and_reports_capacity() {
    use crate::sched::lifecycle::StopRequest;
    let mut staging = Staging::<(), 1>::default();
    let mut context = Context::new(Tag::ZERO, &mut staging);
    context
        .stop(StopRequest::Graceful {
            delay: Duration::from_nanos(7),
        })
        .unwrap();
    assert!(context.stop(StopRequest::Abort).is_err());
    assert!(context.failed());
    let mut commands = staging.drain();
    assert!(
        matches!(commands.next(), Some(StagedCommand::Stop(StopRequest::Graceful { delay })) if delay == Duration::from_nanos(7))
    );
}

#[test]
fn shared_writer_orders_actions_and_last_output_before_stop() {
    use crate::sched::lifecycle::StopRequest;
    let mut staging = Staging::<u32, 5>::default();
    let mut output = OutputSlot::default();
    let mut context = Context::new(Tag::ZERO, &mut staging);
    let writer = context.writer();
    let port = output.writer();
    let send = |id, value| {
        writer
            .schedule(ActionIndex::new(id), Duration::ZERO, value)
            .unwrap()
    };
    writer.set_output(&port, 0);
    send(0, 1);
    send(1, 2);
    writer.set_output(&port, 3);
    send(0, 4);
    writer.stop(StopRequest::Abort).unwrap();
    staging
        .collect_output(PortIndex::new(0), &mut output, |v| v)
        .unwrap();
    let mut commands = staging.drain();
    for (id, expected) in [(0, 1), (1, 2)] {
        assert!(
            matches!(commands.next(), Some(StagedCommand::Schedule{action, value,..}) if action == ActionIndex::new(id) && value == expected)
        );
    }
    assert!(matches!(
        commands.next(),
        Some(StagedCommand::Port { value: 3, .. })
    ));
    assert!(
        matches!(commands.next(), Some(StagedCommand::Schedule{action,value:4,..}) if action == ActionIndex::new(0))
    );
    assert!(matches!(
        commands.next(),
        Some(StagedCommand::Stop(StopRequest::Abort))
    ));
}

#[test]
fn rejected_conversion_discards_nested_submission_before_reuse() {
    struct Owned<'a>(&'a Cell<u32>);
    impl Drop for Owned<'_> {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }
    let drops = Cell::new(0);
    let mut rows = FixedCommands::<Owned<'_>, 2>::default();
    let port = PortIndex::new(0);
    let mut effect = crate::sched::effects::DirectOutcome::None;
    let mut original = Some(Owned(&drops));
    {
        let writer = rows.writer(None, &mut effect);
        let result = writer.publish(port, || {
            writer.publish(port, || Ok(Owned(&drops)))?;
            assert_eq!(
                writer.publish(port, || Ok(original.take().unwrap())),
                Err("command capacity exceeded")
            );
            Err("conversion failed")
        });
        assert_eq!(result, Err("conversion failed"));
        assert_eq!(drops.get(), 0);
    }
    {
        let writer = rows.writer(None, &mut effect);
        assert_eq!(drops.get(), 1);
        writer
            .publish(port, || Ok(original.take().unwrap()))
            .unwrap();
    }
    drop(rows);
    assert_eq!(drops.get(), 2);
}

#[test]
fn committed_effect_survives_unwind_and_resets_on_reuse() {
    extern crate std;
    use crate::sched::effects::DirectOutcome;
    let mut rows = FixedCommands::<(), 0>::default();
    let mut effect = DirectOutcome::None;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let writer = rows.writer(None, &mut effect);
        writer.record_effect(DirectOutcome::Committed);
        panic!("device failed after committing");
    }));
    assert!(result.is_err());
    assert_eq!(effect, DirectOutcome::Committed);
    let _ = rows.writer(None, &mut effect);
    assert_eq!(effect, DirectOutcome::None);
}
