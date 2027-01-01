//! Check activation, transitions and the fate of pending work.
#![expect(
    dead_code,
    reason = "Included examples expose CLI entry points that tests bypass."
)]

#[path = "../examples/modal_basic.rs"]
mod modal_basic;

mod activation {
    use super::modal_basic::*;
    use boomerang::prelude::Tag;
    use boomerang_util::runner::Runner;
    use core::time::Duration;

    #[test]
    fn transitions_select_one_mode_per_tag() -> anyhow::Result<()> {
        let run = Runner::logical().run(build()?)?;
        let state = run.state::<ModalBasic>("main").unwrap();
        assert!(state.stopped);
        assert_eq!(
            state.trace,
            [
                (State::A, Tag::new(Duration::from_nanos(1), 0)),
                (State::B, Tag::new(Duration::from_nanos(2), 0)),
            ]
        );
        Ok(())
    }
}

mod cycle {
    include!("../examples/modal_count_3_modes.rs");

    #[test]
    fn modal_count_3_modes_cycles_active_mode_only() -> anyhow::Result<()> {
        let run = Runner::logical().run(build()?)?;
        let state = run
            .state::<ModalCount3Modes>("main")
            .expect("top-level state");
        assert_eq!(state.sequence, EXPECTED);
        assert!(state.stopped);
        Ok(())
    }
}

mod precedence {
    include!("../examples/modal_mixed_reactions.rs");

    #[test]
    fn shared_and_scoped_reactions_keep_declaration_order() -> anyhow::Result<()> {
        let run = Runner::logical()
            .with_timeout(core::time::Duration::from_millis(250))
            .run(build()?)?;
        assert_eq!(run.state::<MixedReactions>("main").unwrap().x, 12341245);
        Ok(())
    }
}

mod dependencies {
    include!("../examples/modal_cycle_breaker.rs");

    #[test]
    fn modal_cycle_breaker_allows_mutually_exclusive_dependencies() -> anyhow::Result<()> {
        Runner::logical().run(build()?)?;
        Ok(())
    }

    #[derive(Interface, Default)]
    struct Ports {
        input: Input<()>,
        output: Output<()>,
    }
    #[derive(Default, Reactor)]
    #[reactor(interface=Ports)]
    struct Forward;
    #[reactions]
    impl Forward {
        #[reaction(input)]
        fn forward(&self, mut output: Out<()>) -> ReactionResult {
            output.set(())
        }
    }

    #[derive(Resources)]
    struct Local {
        modes: Modes<State>,
        #[mode(State::Idle)]
        left: Child<Forward>,
        #[mode(State::Active)]
        right: Child<Forward>,
    }
    #[derive(Default)]
    struct Parent;
    impl Reactor for Parent {
        type Interface = ();
        type Resources = Local;
        type Config = ();
        fn configure(_: &()) -> Result<Local, Error> {
            Ok(Local {
                modes: Default::default(),
                left: Child::new(())?,
                right: Child::new(())?,
            })
        }
    }
    #[reactions]
    impl Parent {
        #[reaction(startup)]
        fn start(&self, stop: Stop) -> ReactionResult {
            stop.request()
        }
    }

    #[test]
    fn modal_cycle_breaker_allows_child_reactors_in_mutually_exclusive_modes() -> anyhow::Result<()>
    {
        let mut app = ApplicationBuilder::immediate("child_breaker")?;
        app.component::<Parent>("main", ())?;
        for (a, b) in [("main/left", "main/right"), ("main/right", "main/left")] {
            let from = app.ports(a)?.output::<()>("output")?;
            let to = app.ports(b)?.input::<()>("input")?;
            app.connect(&from, &to)?;
        }
        Runner::logical().run(app.finish()?)?;
        Ok(())
    }
}

mod banks {
    include!("../examples/modal_multiport_bank.rs");

    #[test]
    fn modal_multiport_bank_routes_inside_active_mode() -> anyhow::Result<()> {
        let run = Runner::logical()
            .with_timeout(std::time::Duration::from_nanos(1))
            .run(build()?)?;
        for i in 0..WIDTH {
            assert!(
                run.state::<Node>(&format!("main/nodes[{i}]"))
                    .unwrap()
                    .received
            );
        }
        Ok(())
    }
}

mod children {
    include!("../examples/modal_nested_reactions.rs");

    #[test]
    fn inactive_child_has_state_but_no_startup_callback() -> anyhow::Result<()> {
        let run = Runner::logical().run(build()?)?;
        assert!(run.state::<Parent>("main").unwrap().0);
        assert!(run.state::<InactiveChild>("main/inactive_child").is_some());
        Ok(())
    }
}

mod history {
    include!("../examples/modal_actions.rs");

    #[test]
    fn history_preserves_order_within_one_logical_instant() -> anyhow::Result<()> {
        let run = Runner::logical()
            .with_timeout(Duration::from_nanos(1))
            .run(build(Entry::Immediate)?)?;
        let state = run.state::<Example>("main").unwrap();
        assert!(state.left && state.returned);
        let seen = &state.seen;
        assert_eq!(seen.iter().map(|p| p.1).collect::<Vec<_>>(), [1, 2]);
        assert!(seen[0].0 < seen[1].0);
        assert_eq!(seen[1].0.offset(), Duration::ZERO);
        Ok(())
    }
}

mod delays {
    include!("../examples/modal_delayed_connections.rs");

    #[test]
    fn only_history_preserves_scoped_connections_and_actions() -> anyhow::Result<()> {
        for history in [false, true] {
            let run = Runner::logical()
                .with_timeout(Duration::from_nanos(15))
                .run(build(history)?)?;
            let state = run.state::<Parent>("main").unwrap();
            assert!(state.entered && state.resumed && state.queued);
            let expected = history.then(|| Tag::new(Duration::from_nanos(13), 0));
            for path in ["main/sink", "main/via_action"] {
                assert_eq!(
                    run.state::<Sink>(path).unwrap().0,
                    expected.as_slice(),
                    "{path}, history={history}"
                );
            }
            assert_eq!(DROPS[usize::from(history)].load(Ordering::SeqCst), 1);
        }
        Ok(())
    }
}

mod reset {
    include!("../examples/modal_reset_reactions.rs");

    #[test]
    fn only_explicit_reset_entry_runs_the_reset_callback() -> anyhow::Result<()> {
        for enter in [false, true] {
            let run = Runner::logical()
                .with_timeout(std::time::Duration::from_nanos(10))
                .run(build(enter)?)?;
            let state = run.state::<Reset>("main").unwrap();
            assert!(state.checked);
            assert_eq!(state.count, u32::from(enter));
            assert_eq!(state.value, if enter { 0 } else { 42 });
        }
        Ok(())
    }

    #[derive(Default, Reactor)]
    #[reactor(resources=Local)]
    struct Empty(bool);
    #[reactions]
    impl Empty {
        #[reaction(startup)]
        fn enter(&self, #[reset(State::Active)] next: Transition) -> ReactionResult {
            next.request()
        }
        #[reaction(shutdown)]
        fn check(&mut self, tag: Tag) {
            assert_eq!(tag.microstep(), 1);
            self.0 = true;
        }
    }
    #[test]
    fn empty_reset_transition_keeps_automatic_shutdown_at_first_microstep() -> anyhow::Result<()> {
        let mut app = ApplicationBuilder::immediate("empty_reset")?;
        app.component::<Empty>("main", ())?;
        let run = Runner::logical().run(app.finish()?)?;
        assert!(run.state::<Empty>("main").unwrap().0);
        Ok(())
    }
}

mod lifecycle {
    include!("../examples/modal_startup_shutdown.rs");

    #[test]
    fn startup_and_shutdown_run_once_even_after_reentry() -> anyhow::Result<()> {
        for (timeout, entries) in [(false, 2), (true, 1)] {
            let run = if timeout {
                Runner::logical().with_timeout(std::time::Duration::from_nanos(5))
            } else {
                Runner::logical()
            }
            .run(build(timeout)?)?;
            let state = run.state::<Lifecycle>("main").unwrap();
            assert_eq!(
                (state.starts, state.stops, state.entries),
                (1, 1, entries),
                "timeout={timeout}"
            );
        }
        Ok(())
    }
}

#[cfg(feature = "persistence")]
mod observed {
    use super::modal_basic::State;
    use boomerang::{prelude::*, Recording};
    use core::time::Duration;

    #[derive(Default, Resources)]
    struct Local {
        modes: Modes<State>,
        select: Logical<()>,
    }

    #[derive(Default, Interface)]
    #[interface(contract = "test.deferred", contract_version = 1)]
    struct Ports {}

    #[derive(Reactor)]
    #[reactor(interface = Ports, resources = Local, config = bool)]
    struct Deferred(bool);

    #[reactions]
    impl Deferred {
        #[init]
        fn new(stop_early: bool) -> Self {
            Self(stop_early)
        }

        #[reaction(startup)]
        fn decide(&self, mut select: Schedule<()>, stop: Stop) -> ReactionResult {
            select.now(())?;
            if self.0 {
                stop.request()?;
            }
            Ok(())
        }

        #[reaction(select)]
        fn apply(&self, #[reset(State::B)] next: Transition) -> ReactionResult {
            next.request()
        }
    }

    #[test]
    fn shutdown_can_prevent_a_deferred_mode_change() -> anyhow::Result<()> {
        for stop_early in [false, true] {
            let mut builder = ApplicationBuilder::new("deferred")?;
            builder.component::<Deferred>("main", stop_early)?;
            let mode = builder.record_mode("main", "modes")?;
            let app = builder.finish()?;
            let history = app
                .deployment()
                .record(Recording::persistent().capture(&mode).finish())
                .compile()?
                .run_logical(None)?
                .into_recording()?;
            let changes = history.events(&mode)?;
            if stop_early {
                assert!(changes.is_empty());
            } else {
                assert_eq!(changes.len(), 1);
                assert_eq!(changes[0].tag, Tag::new(Duration::ZERO, 1));
                assert_eq!(changes[0].value, "mode_b");
            }
        }
        Ok(())
    }
}
