//! Check direct effects, rejected capabilities and final state extraction.
#![expect(
    dead_code,
    reason = "Included examples expose CLI entry points that tests bypass."
)]

include!("../examples/deployment.rs");

use boomerang::runtime::Terminal;
#[test]
fn shared_source_stops_after_five_publications() -> Result<(), Box<dyn std::error::Error>> {
    let (graph, source) = build()?;
    let mut run = Runner::default().run(graph)?;
    assert_eq!(run.terminal, Terminal::Graceful);
    assert_eq!(
        run.take_state::<components::Source>(&source).unwrap().next,
        6
    );
    Ok(())
}

mod initialization {
    // Reject unsupported capabilities before an initializer can touch the device.
    use boomerang::{
        builder::InitializerCapabilities, prelude::*, Describe, Frame, ReactorImplementation,
        Signature,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    static INITIALIZER_CALLS: AtomicUsize = AtomicUsize::new(0);

    #[derive(Reactor)]
    #[reactor(config=InitializerCapabilities)]
    struct Driver;
    impl Describe for Driver {
        type Declaration = Self;
        fn describe<T>(emit: impl FnOnce(&[Signature<'_>]) -> T) -> T {
            emit(&[Signature {
                id: "apply",
                effect: Some(EffectContract::Supervised),
                priority: 0,
                deadline: None,
                mode: "",
                mutable: false,
                triggers: &["startup"],
                args: &[],
            }])
        }
    }
    impl Initialize for Driver {
        fn hosted_requirements(
            config: &InitializerCapabilities,
        ) -> Option<&InitializerCapabilities> {
            Some(config)
        }
        fn initialize(_: InitializerCapabilities) -> Result<Self, Error> {
            INITIALIZER_CALLS.fetch_add(1, Ordering::SeqCst);
            Ok(Self)
        }
    }
    impl ReactorImplementation for Driver {
        fn invoke(&mut self, _: boomerang::MethodIndex, _: &Frame<'_>) -> InvocationResult {
            Ok(DirectOutcome::Committed.into())
        }
    }

    #[test]
    fn unsupported_capabilities_fail_before_user_initialization() -> anyhow::Result<()> {
        for (output_observer, clock_control, source, action) in [
            (false, false, None, true),
            (true, false, None, false),
            (false, true, None, false),
            (false, false, Some("sensor"), false),
            (true, true, Some("sensor"), false),
        ] {
            let mut app = TopologyBuilder::new("output")?;
            app.register::<Driver>("Driver")?;
            let requirements = InitializerCapabilities {
                source: source.map(str::to_owned),
                actions: if action {
                    vec![boomerang::builder::ActionSlotId::new("Driver/sample").unwrap()]
                } else {
                    vec![]
                },
                clock_control,
                output_observer,
            };
            let Err(error) = app.component::<Driver>("driver", requirements) else {
                panic!("unsupported initializer accepted");
            };
            assert!(error.to_string().contains("unsupported"), "{error}");
            assert!(app.ports("driver").is_err());
        }
        assert_eq!(INITIALIZER_CALLS.load(Ordering::SeqCst), 0);
        Ok(())
    }
}

mod outcomes {
    include!("../examples/output_outcomes.rs");

    use boomerang::{Describe, Frame, ReactorImplementation, Signature};
    #[derive(Reactor)]
    #[reactor(config=Calls)]
    struct Display(Calls);

    #[reactions]
    impl Display {
        #[init]
        fn new(calls: Calls) -> Self {
            Self(calls)
        }

        #[reaction(startup)]
        #[effect]
        fn render(&self) {
            self.0.lock().unwrap().push("render");
        }
    }

    #[cfg(feature = "output-observation")]
    #[test]
    fn output_proof_survives_shutdown_for_the_exact_instance() -> anyhow::Result<()> {
        use boomerang_runtime::time::ProgressBound;
        let mut app = TopologyBuilder::new("pair")?;
        app.register::<Bound<true>>("Bound")?;
        app.component::<Bound<true>>("right", (Calls::default(), DirectOutcome::Unchanged.into()))?;
        app.component::<Bound<true>>("left", (Calls::default(), DirectOutcome::Committed.into()))?;
        let calls = Calls::default();
        app.component::<Display>("display", calls.clone())?;
        let mut compiled = app.finish()?.compile()?;
        let display = compiled.output_observer("display")?;
        let left = compiled.output_observer("left")?;
        let right = compiled.output_observer("right")?;
        let bound = ProgressBound::ThroughTag(Tag::ZERO);
        let display = display.request(bound).unwrap();
        let a = left.request(bound).unwrap();
        let b = right.request(bound).unwrap();
        compiled.run(RunOptions::default())?;
        let effects = display.wait().unwrap().effects;
        assert_eq!(*calls.lock().unwrap(), ["render"]);
        assert_eq!(effects.commitments, 0);
        assert!(!effects.failed && !effects.unknown);
        let a = a.wait().unwrap();
        let b = b.wait().unwrap();
        assert_ne!(a.reactor, b.reactor);
        assert_eq!((a.effects.commitments, b.effects.commitments), (1, 0));
        assert!(left.request(bound).is_err());
        Ok(())
    }

    #[derive(Reactor)]
    #[reactor(config=Calls)]
    struct Failing(Calls);
    #[reactions]
    impl Failing {
        #[init]
        fn new(calls: Calls) -> Self {
            Self(calls)
        }
        #[reaction(startup)]
        #[effect]
        fn apply(&self) -> DirectOutcome {
            self.0.lock().unwrap().push("partial");
            DirectOutcome::Failed
        }
        #[reaction(shutdown)]
        fn stop(&self) {
            self.0.lock().unwrap().push("shutdown");
        }
    }
    #[test]
    fn multiple_effects_and_instances_keep_their_own_order() -> anyhow::Result<()> {
        let left = Calls::default();
        let right = Calls::default();
        Runner::default().run(build(left.clone(), right.clone())?)?;
        assert_eq!(*left.lock().unwrap(), ["apply", "stop"]);
        assert_eq!(*right.lock().unwrap(), ["apply", "stop"]);
        Ok(())
    }
    #[test]
    fn failed_effect_stops_before_shutdown_callbacks() -> anyhow::Result<()> {
        let calls = Calls::default();
        let mut app = TopologyBuilder::new("failure")?;
        app.component::<Failing>("device", calls.clone())?;
        assert!(Runner::default().run(app.finish()?).is_err());
        assert_eq!(*calls.lock().unwrap(), ["partial"]);
        Ok(())
    }
    #[test]
    fn fast_forward_rejects_before_physical_side_effect() -> anyhow::Result<()> {
        let calls = Calls::default();
        let mut app = TopologyBuilder::new("early")?;
        app.component::<Driver>("device", calls.clone())?;
        assert!(Runner::logical().run(app.finish()?).is_err());
        assert!(calls.lock().unwrap().is_empty());
        let mut app = TopologyBuilder::new("early_display")?;
        app.component::<Display>("display", calls.clone())?;
        assert!(Runner::logical().run(app.finish()?).is_err());
        assert!(calls.lock().unwrap().is_empty());
        Ok(())
    }

    // A handwritten binding can omit a report or submit one without a declaration.
    type Binding = (Calls, OutputOutcome);
    struct Bound<const DECLARED: bool>(Binding);
    impl<const DECLARED: bool> Reactor for Bound<DECLARED> {
        type Config = Binding;
        type Resources = ();
        type Interface = ();
        fn configure(_: &Binding) -> Result<(), Error> {
            Ok(())
        }
    }
    impl<const DECLARED: bool> Describe for Bound<DECLARED> {
        type Declaration = Self;
        fn describe<T>(emit: impl FnOnce(&[Signature<'_>]) -> T) -> T {
            emit(&[Signature {
                id: "apply",
                effect: DECLARED.then_some(EffectContract::Supervised),
                priority: 0,
                deadline: None,
                mode: "",
                mutable: false,
                triggers: &["startup"],
                args: &[],
            }])
        }
    }
    impl<const DECLARED: bool> Initialize for Bound<DECLARED> {
        fn initialize(binding: Binding) -> Result<Self, Error> {
            Ok(Self(binding))
        }
    }
    impl<const DECLARED: bool> ReactorImplementation for Bound<DECLARED> {
        fn invoke(&mut self, id: boomerang::MethodIndex, _: &Frame<'_>) -> InvocationResult {
            assert_eq!(id, boomerang::MethodIndex::new(0));
            let (calls, output) = &self.0;
            calls.lock().unwrap().push("apply");
            Ok(*output)
        }
    }
    fn check<const DECLARED: bool>(output: OutputOutcome, valid: bool) -> anyhow::Result<()> {
        let calls = Calls::default();
        let mut app = TopologyBuilder::new("bound")?;
        app.register::<Bound<DECLARED>>("Bound")?;
        app.component::<Bound<DECLARED>>("main", (calls.clone(), output))?;
        let graph = app.finish()?;
        let result = if !DECLARED && output == OutputOutcome::NotReported {
            Runner::logical().run(graph)
        } else {
            Runner::default().run(graph)
        };
        assert_eq!(
            result.is_ok(),
            valid,
            "declared={DECLARED}, output={output:?}"
        );
        assert_eq!(*calls.lock().unwrap(), ["apply"]);
        Ok(())
    }
    #[test]
    fn manual_bindings_must_report_exactly_the_declared_effects() -> anyhow::Result<()> {
        check::<false>(OutputOutcome::NotReported, true)?;
        check::<false>(OutputOutcome::Unsupervised, false)?;
        check::<false>(DirectOutcome::Committed.into(), false)?;
        check::<true>(OutputOutcome::NotReported, false)?;
        check::<true>(OutputOutcome::Unsupervised, false)?;
        for (output, valid) in [
            (DirectOutcome::Unchanged, true),
            (DirectOutcome::Committed, true),
            (DirectOutcome::Failed, false),
        ] {
            check::<true>(output.into(), valid)?;
        }
        Ok(())
    }
}
