//! A delayed delivery remains at its original tag after the producer disappears.
#![cfg(feature = "replay")]
use anyhow::Result;
use boomerang::{prelude::*, Recording};
use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

// A manual payload supplies the same single persistence opt-in as a derived payload.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "persistence", derive(facet::Facet))]
struct Reading(u32);

impl PortPayload for Reading {
    const KEY: SchemaKey = SchemaKey::new("test/reading/v1");

    #[cfg(feature = "persistence")]
    fn persistence() -> Option<boomerang_replay::PayloadCodec> {
        Some(boomerang::PayloadCodec::of::<Self>())
    }
}

#[cfg(feature = "persistence")]
impl PersistentPayload for Reading {}

#[derive(Default, Interface)]
#[interface(contract = "test.signal", contract_version = 1)]
struct Signal {
    output: Output<Reading>,
}

#[derive(Reactor)]
#[reactor(interface = Signal, config = (Arc<AtomicUsize>, u32))]
struct Producer(u32);

#[reactions]
impl Producer {
    #[init]
    fn new(config: (Arc<AtomicUsize>, u32)) -> Self {
        let (count, value) = config;
        count.fetch_add(1, Ordering::SeqCst);
        Self(value)
    }

    #[reaction(startup)]
    fn send(&self, mut output: Out<Reading>) -> ReactionResult {
        output.set(Reading(self.0))
    }
}

#[derive(Default, Interface)]
#[interface(contract = "test.ports", contract_version = 3)]
struct Ports {
    input: Input<Reading>,
    value: Output<u32>,
}

#[derive(Reactor)]
#[reactor(interface = Ports, config = Option<u64>)]
#[resources(tick: Timer = Timer::every(Duration::from_millis(5)))]
struct Sink {
    stop: Option<u64>,
    latest: u32,
}

#[reactions]
impl Sink {
    #[init]
    fn new(stop: Option<u64>) -> Self {
        Self { stop, latest: 0 }
    }

    #[reaction]
    fn update(&mut self, input: &Reading) {
        self.latest = input.0;
    }

    #[reaction(tick)]
    fn poll(&self, tag: Tag, mut value: Out<u32>, stop: Stop) -> ReactionResult {
        value.set(self.latest)?;
        if self
            .stop
            .is_some_and(|ms| tag.offset() >= Duration::from_millis(ms))
        {
            stop.request()?;
        }
        Ok(())
    }
}

#[derive(Default, Reactor)]
#[reactor(interface = Ports)]
struct PhysicalSink(Vec<(Tag, u32)>);

#[reactions]
impl PhysicalSink {
    #[reaction]
    #[effect]
    fn receive(&mut self, tag: Tag, input: &Reading) -> DirectOutcome {
        self.0.push((tag, input.0));
        DirectOutcome::Committed
    }

    #[reaction]
    fn finish(&self, input: &Reading, stop: Stop) -> ReactionResult {
        let _ = input;
        stop.request()
    }
}

#[test]
fn delayed_delivery_and_shutdown_are_recomputed() -> Result<()> {
    let count = Arc::new(AtomicUsize::new(0));
    let mut app = ApplicationBuilder::new("delay")?;
    let source = app.component::<Producer>("source", (count.clone(), 42))?;
    let sink = app.component::<Sink>("recorded_0", Some(20))?;
    app.connections([
        connect(&source.ports.output, &sink.ports.input).after(Duration::from_millis(7))
    ])?;
    let publication = app.record_publication(&source.ports.output)?;
    let by_path = app.record_publication_at::<Reading>("source", "output")?;
    let wrong_type = app.record_publication_at::<u64>("source", "output")?;
    let wrong_direction = app.record_publication_at::<Reading>("recorded_0", "input")?;
    let input = app.record_delivery(&sink.ports.input)?;
    let output = app.record_publication(&sink.ports.value)?;
    let app = app.finish()?;
    #[cfg(not(feature = "persistence"))]
    let capture = || Recording::in_memory().capture(&input).capture(&output);
    #[cfg(feature = "persistence")]
    let capture = || {
        Recording::persistent()
            .capture(&input)
            .capture(&output)
            .finish()
    };
    #[cfg(feature = "persistence")]
    let selected = Recording::persistent()
        .capture(&input)
        .capture(&output)
        .capture(&publication)
        .finish();
    #[cfg(not(feature = "persistence"))]
    let selected = capture().capture(&publication);
    let reference = app
        .deployment()
        .record(selected)
        .compile()?
        .run_logical(None)?
        .into_recording()?;
    assert_eq!(reference.events(&publication)?[0].tag, Tag::ZERO);
    assert_eq!(reference.events(&by_path)?, reference.events(&publication)?);
    for invalid in [
        Recording::in_memory().capture(&wrong_type),
        Recording::in_memory().capture(&wrong_direction),
    ] {
        assert!(app.deployment().record(invalid).compile().is_err());
    }
    assert_eq!(
        reference.events(&input)?[0].tag,
        Tag::new(Duration::from_millis(7), 0)
    );
    let replay = |stop| -> Result<_> {
        app.deployment()
            .include_only([sink.id()])?
            .bind::<Sink>(&sink, stop)?
            .replay_from(&reference)?
            .guard_termination(&reference)?
            .record(capture())
            .compile()?
            .run_logical(None)?
            .into_recording()
    };
    let actual = replay(Some(20))?;
    assert_eq!(
        actual
            .events(&output)?
            .iter()
            .map(|event| event.value)
            .collect::<Vec<_>>(),
        [0, 0, 42, 42, 42]
    );
    reference
        .compare(&actual)
        .stream(&input)?
        .stream(&output)?
        .termination()
        .verify()?;
    let ignored = replay(None)?;
    let error = reference
        .compare(&ignored)
        .termination()
        .verify()
        .unwrap_err();
    assert!(error.to_string().contains("stop"), "{error}");
    let early = replay(Some(10))?;
    let error = reference
        .compare(&early)
        .stream(&output)?
        .verify()
        .unwrap_err();
    assert!(
        error.to_string().contains("incomplete candidate evidence"),
        "{error}"
    );
    let physical = || -> Result<_> {
        app.deployment()
            .include_only([sink.id()])?
            .bind::<PhysicalSink>(&sink, ())?
            .replay_from(&reference)
    };
    let native = physical()?.compile()?.run(Default::default())?;
    assert_eq!(
        native.state::<PhysicalSink>("recorded_0").unwrap().0,
        [(Tag::new(Duration::from_millis(7), 0), 42)]
    );
    assert!(physical()?
        .record(capture())
        .compile()?
        .run_logical(None)
        .is_err());
    let guarded = app
        .deployment()
        .include_only([sink.id()])?
        .replay_from(&reference)?
        .guard_termination(&reference)?
        .record(capture())
        .compile()?;
    assert!(guarded.run(Default::default()).is_err());
    let unobserved = app
        .deployment()
        .include_only([sink.id()])?
        .replay_from(&reference)?
        .compile()?;
    assert!(unobserved
        .run_logical(Some(Duration::from_millis(5)))
        .is_err());
    assert_eq!(count.load(Ordering::SeqCst), 1);
    #[cfg(feature = "mcap")]
    let bundle = boomerang::RecordingBundle::new(20u64, reference);
    #[cfg(feature = "mcap")]
    let reference = bundle.history();
    #[cfg(feature = "mcap")]
    {
        use boomerang::replay::Mcap;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("delay.mcap");
        let mut fresh = ApplicationBuilder::new("delay")?;
        let producer = fresh.component::<Producer>("source", (count.clone(), 42))?;
        let consumer = fresh.component::<Sink>("recorded_0", Some(20))?;
        fresh
            .connections([connect(&producer.ports.output, &consumer.ports.input)
                .after(Duration::from_millis(7))])?;
        fresh.record_publication(&producer.ports.output)?;
        fresh.record_publication(&consumer.ports.value)?;
        let boundary_input = fresh.record_delivery(&consumer.ports.input)?;
        let fresh = fresh.finish()?;
        let boundary = fresh.boundary([consumer.id()])?;
        let automatic = Recording::persistent()
            .capture_boundary(&boundary)?
            .finish();
        Mcap::write(&path, &bundle)?;
        let loaded = Mcap::open(&path)?.load::<u64>(&fresh)?;
        let actual = fresh
            .deployment()
            .include_only([consumer.id()])?
            .bind::<Sink>(&consumer, Some(*loaded.configuration()))?
            .replay_from(loaded.history())?
            .record(automatic)
            .compile()?
            .run_logical(None)?
            .into_recording()?;
        let indexed = Mcap::open(&path)?.stream::<u64>(&fresh)?;
        assert_eq!(indexed.configuration(), loaded.configuration());
        for _ in 0..2 {
            let streamed = fresh
                .deployment()
                .include_only([consumer.id()])?
                .replay_from(&indexed)?
                .record(
                    Recording::persistent()
                        .capture_boundary(&boundary)?
                        .finish(),
                )
                .compile()?
                .run_logical(None)?
                .into_recording()?;
            actual
                .compare(&streamed)
                .stream(&boundary_input)?
                .verify()?;
        }
        let replay_path = dir.path().join("automatic.mcap");
        Mcap::write(
            &replay_path,
            &boomerang::RecordingBundle::new(20u64, actual),
        )?;
        let automatic = Mcap::open(&replay_path)?.load::<u64>(&app)?;
        let events = automatic.history().events(&input)?;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].tag, Tag::new(Duration::from_millis(7), 0));
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }
    // The later output mismatch is registered first. The delivery still wins.
    let changed = app
        .deployment()
        .bind::<Producer>(&source, (count, 43))?
        .record(capture())
        .compile()?
        .run_logical(None)?
        .into_recording()?;
    let error = reference
        .compare(&changed)
        .stream(&output)?
        .stream(&input)?
        .verify()
        .unwrap_err();
    let detail = error.to_string();
    assert!(
        detail.contains("7ms+0") && detail.contains("expected Reading(42), actual Reading(43)"),
        "{detail}"
    );
    #[cfg(not(feature = "mcap"))]
    let reference = &reference;
    // A guard can limit a complete application independently of input substitution.
    assert!(app
        .deployment()
        .guard_termination(reference)?
        .compile()
        .is_err());
    assert!(app
        .deployment()
        .record(capture())
        .resolve_with_bounds(Default::default())
        .is_err());
    for deployment in [
        app.deployment().guard_termination(reference)?,
        app.deployment()
            .guard_termination(reference)?
            .include_only([sink.id()])?
            .replay_from(reference)?,
    ] {
        let guarded = deployment
            .record(capture())
            .compile()?
            .run_logical(None)?
            .into_recording()?;
        reference
            .compare(&guarded)
            .stream(&input)?
            .termination()
            .verify()?;
    }
    let missing = app
        .deployment()
        .record(Recording::in_memory().capture(&output))
        .compile()?
        .run_logical(None)?
        .into_recording()?;
    let error = app
        .deployment()
        .include_only([sink.id()])?
        .replay_from(&missing)?
        .compile()
        .unwrap_err();
    assert!(
        error.to_string().contains("missing recorded delivery"),
        "{error}"
    );
    Ok(())
}

#[derive(Default, Reactor)]
#[reactor(interface = Signal)]
struct FinalSource;

#[reactions]
impl FinalSource {
    #[reaction(shutdown)]
    fn publish(&self, mut output: Out<Reading>) -> ReactionResult {
        output.set(Reading(7))
    }
}

#[test]
fn shutdown_deliveries_cannot_be_ordinary_wakeups() -> Result<()> {
    let mut app = ApplicationBuilder::new("shutdown")?;
    let source = app.component::<FinalSource>("source", ())?;
    let sink = app.component::<Sink>("sink", Some(5))?;
    app.connections([connect(&source.ports.output, &sink.ports.input)])?;
    let input = app.record_delivery(&sink.ports.input)?;
    let app = app.finish()?;
    let reference = app
        .deployment()
        .record(Recording::in_memory().capture(&input))
        .compile()?
        .run_logical(None)?
        .into_recording()?;
    assert_eq!(reference.events(&input)?[0].value, Reading(7));
    let error = app
        .deployment()
        .include_only([sink.id()])?
        .replay_from(&reference)?
        .compile()
        .unwrap_err();
    assert!(error.to_string().contains("shutdown delivery"), "{error}");
    Ok(())
}

#[derive(Clone, PortPayload)]
struct Local;

#[test]
fn local_capture() -> Result<()> {
    let app = ApplicationBuilder::new("local")?;
    let local = app.record_publication_at::<Local>("root", "value")?;
    let _capture = Recording::in_memory().capture(&local);
    assert_eq!(
        Local::KEY.as_str(),
        concat!(env!("CARGO_PKG_NAME"), "::Local/v1")
    );
    Ok(())
}

#[cfg(feature = "persistence")]
#[test]
fn nested_persistence_uses_root_contract() -> Result<()> {
    use boomerang_replay::Declarations;
    #[derive(Clone, facet::Facet, PortPayload)]
    #[payload(persistent, key = "test/event/v1")]
    struct Event(u32);
    let mut app = ApplicationBuilder::new("nested")?;
    app.contract::<Ports>("root")?;
    let stream = app.record_publication_at::<Event>("root/child", "event")?;
    let app = app.finish()?;
    let binding = app.declarations().binding(stream.point())?;
    assert_eq!(binding.contract, ("test.ports", 3));
    assert_eq!(binding.key, "test/event/v1");
    let _capture = Recording::persistent().capture(&stream).finish();
    Ok(())
}

#[cfg(feature = "persistence")]
#[test]
fn boundary_checks_only_required_indexed_payloads() -> Result<()> {
    #[derive(Clone, facet::Facet, PortPayload)]
    #[payload(persistent)]
    struct Unsupported(std::result::Result<u32, u32>);

    #[derive(Default, Interface)]
    struct Group {
        data: [Input<Unsupported>; 2],
    }

    #[derive(Default, Interface)]
    #[interface(contract = "test.indexed", contract_version = 1)]
    struct Indexed {
        group: Group,
        source: Output<Unsupported>,
    }

    let mut app = ApplicationBuilder::new("indexed")?;
    let producer = app.contract::<Indexed>("producer")?;
    let sink = app.contract::<Indexed>("sink")?;
    app.connections([connect(&producer.ports.source, &sink.ports.group.data[1])])?;
    let app = app.finish()?;
    // This publication cannot affect the selected producer.
    Recording::persistent()
        .capture_boundary(&app.boundary([producer.id()])?)?
        .scenario(&app)?;
    let Err(error) = Recording::persistent()
        .capture_boundary(&app.boundary([sink.id()])?)?
        .scenario(&app)
    else {
        anyhow::bail!("an unsupported delivery schema reached scenario construction");
    };
    let detail = format!("{error:#}");
    assert!(
        detail.contains("sink/group.data/#b1") && detail.contains("unsupported"),
        "{detail}"
    );
    Ok(())
}

#[cfg(feature = "persistence")]
#[test]
fn capture_follows_actual_feedback_providers() -> Result<()> {
    #[derive(Default, Interface)]
    #[interface(contract = "test.return", contract_version = 1)]
    struct Return {
        command: Input<u32>,
        reply: Output<Reading>,
    }

    #[derive(Default, Reactor)]
    #[reactor(interface = Return)]
    #[resources(tick: Timer = Timer::every(Duration::from_millis(5)))]
    struct Plant(u32);

    #[reactions]
    impl Plant {
        #[reaction]
        fn update(&mut self, command: &u32) {
            self.0 = *command + 1;
        }

        #[reaction(tick)]
        fn publish(&self, mut reply: Out<Reading>) -> ReactionResult {
            reply.set(Reading(self.0))
        }
    }

    let mut app = ApplicationBuilder::new("feedback")?;
    let sink = app.component::<Sink>("sink", Some(10))?;
    let plant = app.component::<Plant>("plant", ())?;
    app.connections([
        connect(&sink.ports.value, &plant.ports.command),
        connect(&plant.ports.reply, &sink.ports.input).after(Duration::from_millis(2)),
    ])?;
    let command = app.record_publication(&sink.ports.value)?;
    let reply = app.record_delivery(&sink.ports.input)?;
    let app = app.finish()?;
    let boundary = app.boundary([sink.id()])?;
    let capture = || Recording::persistent().capture_boundary(&boundary);
    let full = app
        .deployment()
        .record(capture()?.finish())
        .compile()?
        .run_logical(None)?
        .into_recording()?;
    assert!(full.contains(&command)?);
    assert_eq!(full.events(&reply)?[0].value, Reading(1));
    let selected = std::collections::BTreeSet::from([sink.id().clone()]);
    let evidence = full.dependencies().unwrap();
    let paths = evidence.feedback(&selected)?;
    assert_eq!(paths.len(), 1);
    assert_eq!(&paths[0].source, command.point().port());
    assert_eq!(&paths[0].target, reply.point().port());
    assert_eq!(
        paths[0].minimum_arrival(Tag::new(Duration::ZERO, 4))?,
        Tag::new(Duration::from_millis(2), 0)
    );

    // A bound implementation with the same interface can ignore the command entirely.
    #[derive(Default, Reactor)]
    #[reactor(interface = Return)]
    struct Independent;

    #[reactions]
    impl Independent {
        #[reaction(startup)]
        fn initial(&self, mut reply: Out<Reading>) -> ReactionResult {
            reply.set(Reading(8))
        }
    }

    let independent = app
        .deployment()
        .bind::<Independent>(&plant, ())?
        .record(capture()?.finish())
        .compile()?
        .run_logical(None)?
        .into_recording()?;
    assert!(!independent.contains(&command)?);
    assert_eq!(independent.events(&reply)?[0].value, Reading(8));
    assert_ne!(
        independent.dependencies().unwrap().implementations[plant.id()],
        evidence.implementations[plant.id()]
    );
    for explicit in [false, true] {
        let mut selection = capture()?;
        if explicit {
            selection = selection.capture(&command);
        }
        let isolated = app
            .deployment()
            .include_only([sink.id()])?
            .replay_from(&full)?
            .record(selection.finish())
            .compile()?
            .run_logical(None)?
            .into_recording()?;
        assert_eq!(isolated.events(&reply)?, full.events(&reply)?);
        assert_eq!(isolated.contains(&command)?, explicit);
        let actual = isolated.dependencies().unwrap();
        assert_eq!(actual.roots, selected);
        assert_eq!(
            actual.substitutions().next().unwrap().delivery,
            *reply.point().port()
        );
        assert!(actual.feedback(&selected)?.is_empty());
    }
    Ok(())
}

#[cfg(feature = "persistence")]
#[test]
fn isolated_silence_and_reference_horizons() -> Result<()> {
    use boomerang::{Replay, ReplayStop, Validity};
    let count = Arc::new(AtomicUsize::new(0));
    let mut app = ApplicationBuilder::new("silence")?;
    let source = app.component::<Producer>("source", (count.clone(), 42))?;
    let sink = app.component::<Sink>("sink", Some(10))?;
    app.connections([
        connect(&source.ports.output, &sink.ports.input).after(Duration::from_millis(7))
    ])?;
    let input = app.record_delivery(&sink.ports.input)?;
    let output = app.record_publication(&sink.ports.value)?;
    let app = app.finish()?;
    let boundary = app.boundary([sink.id()])?;
    let horizon = Tag::new(Duration::from_millis(10), 0);
    let scenario = Recording::persistent()
        .capture(&input)
        .scenario(&app)?
        .finish(horizon)?;
    let mut foreign = ApplicationBuilder::new("silence")?;
    let foreign_sink = foreign.component::<Sink>("sink", None)?;
    let foreign = foreign.finish()?;
    let foreign_boundary = foreign.boundary([foreign_sink.id()])?;
    assert!(app
        .deployment()
        .replay(Replay::from(&scenario).boundary(&foreign_boundary))
        .is_err());
    let missing = Recording::persistent().scenario(&app)?.finish(horizon)?;
    let error = app
        .deployment()
        .replay(Replay::from(&missing).boundary(&boundary))?
        .compile()
        .unwrap_err();
    assert!(format!("{error:#}").contains("sink/input"));
    let unsupported = Recording::persistent().capture(&output).write_to(
        boomerang_replay::streaming::Destination::new("unused".into(), |_| unreachable!()),
    );
    let error = app
        .deployment()
        .replay(Replay::from(&scenario).boundary(&boundary))?
        .record(unsupported)
        .compile()
        .unwrap_err();
    assert!(error.to_string().contains("online verification"));
    let run = app
        .deployment()
        .replay(Replay::from(&scenario).boundary(&boundary))?
        .record(Recording::in_memory().capture(&output))
        .compile()?
        .run_logical(None)?;
    let report = run.replay_report().unwrap();
    assert_eq!(report.stop, Some(ReplayStop::Horizon));
    assert!(!report.inclusive);
    assert_eq!(
        report.last_completed,
        Some(Tag::new(Duration::from_millis(5), 0))
    );
    assert_eq!(
        report.validity(input.point().port(), horizon),
        Validity::Unchecked
    );
    assert!(run
        .into_recording()
        .and_then(|r| r.complete_boundary())
        .is_err());
    assert_eq!(count.load(Ordering::SeqCst), 0);
    let reference = app
        .deployment()
        .record(Recording::in_memory().capture(&input).capture(&output))
        .compile()?
        .run_logical(None)?
        .into_recording()?;
    let replay = || {
        app.deployment().bind::<Sink>(&sink, None)?.replay(
            Replay::from(&reference)
                .boundary(&boundary)
                .compare(&input)
                .compare(&output),
        )
    };
    let run = replay()?.compile()?.run_logical(None)?;
    let report = run.replay_report().unwrap();
    assert!(report.inclusive && report.first_difference().is_none());
    assert_eq!(report.stop, Some(ReplayStop::Horizon));
    assert_eq!(
        report.validity(input.point().port(), report.horizon),
        Validity::Verified
    );
    assert_eq!(run.state::<Sink>("sink").unwrap().latest, 42);
    let limited = replay()?
        .compile()?
        .run_logical(Some(Duration::from_millis(5)))?;
    assert_eq!(
        limited.replay_report().unwrap().stop,
        Some(ReplayStop::Limit)
    );
    assert_eq!(limited.state::<Sink>("sink").unwrap().latest, 0);
    assert_eq!(count.load(Ordering::SeqCst), 1);
    Ok(())
}

#[cfg(feature = "persistence")]
#[test]
fn writer_failure_reaches_logical_execution_after_the_only_publication() -> Result<()> {
    use boomerang_replay::{
        evidence::{Completion, Event},
        streaming::{Destination, Writer},
    };
    struct Full;
    impl Writer for Full {
        fn write(&mut self, _: Event<'_>) -> Result<()> {
            anyhow::bail!("device full")
        }
        fn publish(self: Box<Self>, _: &Completion) -> Result<u64> {
            panic!("failed writer cannot publish")
        }
    }
    let mut app = ApplicationBuilder::new("failure")?;
    let source = app.component::<Producer>("source", (Arc::default(), 42))?;
    let sink = app.component::<Sink>("sink", Some(100_000))?;
    app.connections([connect(&source.ports.output, &sink.ports.input)])?;
    let stream = app.record_publication(&source.ports.output)?;
    let app = app.finish()?;
    let capture = || Recording::persistent().capture(&stream);
    let invalid = capture().configuration(&42u32).finish();
    let error = app.deployment().record(invalid).compile().unwrap_err();
    assert!(error.to_string().contains("write_to"));
    let output = Destination::new("full".into(), |_| Ok(Box::new(Full)));
    let compiled = app
        .deployment()
        .record(capture().write_to(output))
        .compile()?;
    let error = compiled.run_logical(None).err().expect("failed writer");
    assert!(format!("{error:#}").contains("device full"), "{error:#}");
    Ok(())
}

/// A logical run must wait between turns even when the file contains back-to-back microsteps.
#[cfg(feature = "mcap")]
#[test]
fn indexed_input_refills_while_streaming_the_candidate() -> Result<()> {
    use boomerang::replay::Mcap;
    let mut builder = ApplicationBuilder::new("refill")?;
    let source = builder.component::<Producer>("source", (Arc::default(), 0))?;
    let sink = builder.component::<Sink>("sink", Some(5))?;
    builder.connections([connect(&source.ports.output, &sink.ports.input)])?;
    let input = builder.record_delivery(&sink.ports.input)?;
    let app = builder.finish()?;
    let mut profile = app.inputs::<u32>();
    let mut foreign = ApplicationBuilder::new("refill")?;
    let wrong = foreign.component::<Producer>("source", (Arc::default(), 0))?;
    assert!(profile.delivery(&wrong, &input).is_err());
    profile.delivery(&source, &input)?;
    assert!(profile.delivery(&source, &input).is_err());
    let mut scenario = Recording::persistent().capture(&input).scenario(&app)?;
    for n in 0..512u32 {
        scenario.deliver(&input, Tag::new(Duration::ZERO, u64::from(n)), Reading(n))?;
    }
    let bundle = boomerang::RecordingBundle::new(
        5u32,
        scenario.finish(Tag::new(Duration::from_millis(6), 0))?,
    );
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("inputs.mcap");
    let candidate = dir.path().join("candidate.mcap");
    Mcap::write(&path, &bundle)?;
    let indexed = Mcap::open(&path)?.buffer_bytes(128).stream::<u32>(&app)?;
    let guarded = app
        .deployment()
        .include_only([sink.id()])?
        .replay_from(&indexed)?
        .guard_termination(bundle.history())?
        .record(Recording::in_memory().capture(&input));
    let error = guarded.compile().unwrap_err();
    assert!(error.to_string().contains("streaming input"), "{error}");
    let run = || -> Result<_> {
        app.deployment()
            .include_only([sink.id()])?
            .replay_from(&indexed)?
            .record(
                Recording::persistent()
                    .configuration(&5u32)
                    .capture(&input)
                    .write_to(Mcap::create(&candidate)?),
            )
            .compile()?
            .run_logical(None)
    };
    run()?;
    let loaded = Mcap::open(&candidate)?.load::<u32>(&app)?;
    assert_eq!(
        loaded.history().events(&input)?,
        bundle.history().events(&input)?
    );
    let prior = std::fs::read(&candidate)?;
    std::fs::File::create(&path)?;
    assert!(run().is_err());
    assert_eq!(std::fs::read(&candidate)?, prior);
    Ok(())
}

#[cfg(feature = "mcap")]
#[test]
fn profile_requires_each_delivery_through_shutdown() -> Result<()> {
    use boomerang::InputMode;
    let mut builder = ApplicationBuilder::new("delivery-count")?;
    let count = Arc::new(AtomicUsize::new(0));
    let source = builder.component::<Producer>("source", (count.clone(), 42))?;
    let sink = builder.component::<Sink>("sink", Some(20))?;
    let silent = builder.component::<Sink>("silent", None)?;
    builder.connections([
        connect(&source.ports.output, &sink.ports.input).after(Duration::from_millis(7)),
        connect(&source.ports.output, &silent.ports.input).after(Duration::from_secs(1)),
    ])?;
    let input = builder.record_delivery(&sink.ports.input)?;
    let other = builder.record_delivery(&silent.ports.input)?;
    let app = builder.finish()?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("test.mcap");
    let profile = || -> Result<_> {
        let mut p = app.inputs::<u32>();
        p.delivery(&source, &input)?;
        p.delivery(&source, &other)?;
        Ok(p)
    };
    let mut profiles = boomerang::InputProfiles::new("footage", profile()?);
    profiles.isolated("sink", app.boundary([sink.id(), silent.id()])?)?;
    assert!(profiles
        .isolated("sink", app.boundary([sink.id()])?)
        .is_err());
    let union = dir.path().join("profiles.mcap");
    profiles
        .prepare(InputMode::Record(union.clone()), None, 5)?
        .compile(app.deployment())?
        .run_logical(None)?;
    let inspection = boomerang::replay::Mcap::inspect(&union, None)?;
    assert!(inspection.recording.dependencies.is_some());
    assert_eq!(inspection.recording.streams.len(), 2);
    assert_eq!(inspection.profiles.len(), 2);
    let before = count.load(Ordering::SeqCst);
    let mut profiles = boomerang::InputProfiles::new("footage", profile()?);
    profiles.isolated("sink", app.boundary([sink.id(), silent.id()])?)?;
    profiles
        .prepare(InputMode::Replay(union), None, 0)?
        .compile(app.deployment())?
        .run_logical(None)?;
    assert_eq!(count.load(Ordering::SeqCst), before);
    let mut incomplete = app.inputs::<u32>();
    incomplete.delivery(&source, &input)?;
    assert!(incomplete
        .prepare(InputMode::Record(path.clone()), 5)
        .is_err());
    profile()?
        .prepare(InputMode::Record(path.clone()), 5)?
        .compile(app.deployment())?
        .run_logical(None)?;
    let replay = |stop| -> Result<_> {
        let session = profile()?.prepare(InputMode::Replay(path.clone()), 0)?;
        assert_eq!(*session.config(), 5);
        session
            .compile(app.deployment().bind::<Sink>(&sink, Some(stop))?)?
            .run_logical(None)
    };
    let run = replay(20)?;
    assert_eq!(run.state::<Sink>("sink").unwrap().latest, 42);
    assert_eq!(count.load(Ordering::SeqCst), before + 1);
    let Err(err) = replay(0) else {
        panic!("premature stop accepted")
    };
    assert!(format!("{err:#}").contains("sink/input"), "{err:#}");
    Ok(())
}

#[cfg(feature = "mcap")]
#[test]
fn storage_stop_preserves_the_native_cutoff() -> Result<()> {
    use boomerang::replay::Mcap;
    use boomerang_replay::streaming::StoragePressure;
    let mut builder = ApplicationBuilder::new("storage")?;
    let source = builder.component::<Producer>("source", (Arc::default(), 42))?;
    let sink = builder.component::<Sink>("sink", Some(1500))?;
    builder.connections([connect(&source.ports.output, &sink.ports.input)])?;
    let input = builder.record_delivery(&sink.ports.input)?;
    let app = builder.finish()?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("limit.mcap");
    let capture = Recording::persistent()
        .configuration(&5u32)
        .capture(&input)
        .write_to(Mcap::create(&path)?.file_bytes(2 << 20));
    let run = app
        .deployment()
        .record(capture)
        .compile()?
        .run(Default::default())?;
    let report = run.recording_report().unwrap();
    assert_eq!(report.storage_stop, Some(StoragePressure::FileLimit));
    assert!(report.bytes <= 2 << 20);
    let file = Mcap::inspect(&path, None)?;
    assert_eq!(file.storage_stop, report.storage_stop);
    let indexed = Mcap::open(&path)?.stream::<u32>(&app)?;
    assert_eq!(indexed.storage_stop(), report.storage_stop);
    let copy = dir.path().join("copy.mcap");
    Mcap::write(&copy, &Mcap::open(&path)?.load::<u32>(&app)?)?;
    assert_eq!(Mcap::inspect(copy, None)?.storage_stop, report.storage_stop);
    assert_eq!(indexed.streams().next().unwrap().1, 1);
    let mut profile = app.inputs::<u32>();
    profile.delivery(&source, &input)?;
    let playback = profile
        .prepare(boomerang::InputMode::Replay(path), 0)?
        .compile(app.deployment().bind::<Sink>(&sink, Some(0))?)?
        .run_logical(None)?;
    assert_eq!(
        playback.delivery_report().unwrap().boundary(),
        report.boundary
    );
    assert_eq!(playback.state::<Sink>("sink").unwrap().latest, 42);
    Ok(())
}
