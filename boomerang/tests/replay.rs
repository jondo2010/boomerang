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

#[derive(Default, Interface)]
#[interface(contract = "test.signal", contract_version = 1)]
struct Signal {
    output: Output<u32>,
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
    fn send(&self, mut output: Out<u32>) -> ReactionResult {
        output.set(self.0)
    }
}

#[derive(Default, Interface)]
#[interface(contract = "test.ports", contract_version = 3)]
struct Ports {
    input: Input<u32>,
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
    fn update(&mut self, input: &u32) {
        self.latest = *input;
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

#[test]
fn delayed_delivery_and_shutdown_are_recomputed() -> Result<()> {
    let count = Arc::new(AtomicUsize::new(0));
    let mut app = TopologyBuilder::deferred("delay")?;
    let source = app.component::<Producer>("source", (count.clone(), 42))?;
    let sink = app.component::<Sink>("recorded_0", Some(20))?;
    app.connections([
        connect(&source.ports.output, &sink.ports.input).after(Duration::from_millis(7))
    ])?;
    let publication = app.record_publication(&source.ports.output)?;
    let by_path = app.record_publication_at::<u32>("source", "output")?;
    let wrong_type = app.record_publication_at::<u64>("source", "output")?;
    let wrong_direction = app.record_publication_at::<u32>("recorded_0", "input")?;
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
        let mut fresh = TopologyBuilder::deferred("delay")?;
        let producer = fresh.component::<Producer>("source", (count.clone(), 42))?;
        let consumer = fresh.component::<Sink>("recorded_0", Some(20))?;
        fresh
            .connections([connect(&producer.ports.output, &consumer.ports.input)
                .after(Duration::from_millis(7))])?;
        fresh.record_publication(&producer.ports.output)?;
        let delivered = fresh.record_delivery(&consumer.ports.input)?;
        fresh.record_publication(&consumer.ports.value)?;
        let fresh = fresh.finish()?;
        Mcap::write(&path, &bundle)?;
        let loaded = Mcap::open(&path)?.load::<u64>(&fresh)?;
        let actual = fresh
            .deployment()
            .include_only([consumer.id()])?
            .bind::<Sink>(&consumer, Some(*loaded.configuration()))?
            .replay_from(loaded.history())?
            .record(Recording::in_memory().capture(&delivered))
            .compile()?
            .run_logical(None)?
            .into_recording()?;
        let events = actual.events(&delivered)?;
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
        detail.contains("7ms+0") && detail.contains("expected 42, actual 43"),
        "{detail}"
    );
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
    fn publish(&self, mut output: Out<u32>) -> ReactionResult {
        output.set(7)
    }
}

#[test]
fn shutdown_deliveries_cannot_be_ordinary_wakeups() -> Result<()> {
    let mut app = TopologyBuilder::deferred("shutdown")?;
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
    assert_eq!(reference.events(&input)?[0].value, 7);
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
    let app = TopologyBuilder::deferred("local")?;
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
    let mut app = TopologyBuilder::deferred("nested")?;
    app.contract::<Ports>("root")?;
    let stream = app.record_publication_at::<Event>("root/child", "event")?;
    let app = app.finish()?;
    let binding = app.declarations().binding(stream.point())?;
    assert_eq!(binding.contract, ("test.ports", 3));
    assert_eq!(binding.key, "test/event/v1");
    let _capture = Recording::persistent().capture(&stream).finish();
    Ok(())
}
