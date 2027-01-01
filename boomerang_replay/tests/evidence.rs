//! Completion evidence must cover the whole run even for stream-only comparisons.
use anyhow::Result;
use boomerang_identity::{ObservationPoint, PortId};
use boomerang_replay::{Recording, Streams};
use boomerang_runtime::{
    sched::{lifecycle::StopRequest, machine::Terminal},
    time::Tag,
};
use boomerang_runtime_types::image::PortIndex;

#[test]
fn completion_must_cover_stop_requests_and_selected_events() -> Result<()> {
    let owner = Streams::default();
    let id = PortId::new("sensor/frame")?;
    let stream = owner.stream::<u32>(ObservationPoint::Delivery(id.clone()));
    let port = PortIndex::new(0);
    let start = || {
        Recording::in_memory()
            .capture(&stream)
            .resolve(&owner, None, |_, _| Ok(()))?
            .bind(&[(id.clone(), port)].into())
    };
    let later = Tag::new(Default::default(), 1);
    let mut recorder = start()?;
    recorder.accepted_stop(
        later,
        StopRequest::Graceful {
            delay: Default::default(),
        },
    );
    recorder.end(Terminal::Graceful, Some(Tag::ZERO));
    assert!(recorder.seal().is_err());
    let mut recorder = start()?;
    recorder.end(Terminal::Idle, Some(Tag::ZERO));
    assert!(recorder.capture_port(port, later, &42u32).is_err());
    assert!(recorder.seal().is_err());
    Ok(())
}

#[test]
fn aborted_candidate_cannot_prove_absence() -> Result<()> {
    let owner = Streams::default();
    let id = PortId::new("sensor/frame")?;
    let stream = owner.stream::<u32>(ObservationPoint::Delivery(id.clone()));
    let empty = |terminal| {
        let mut recorder = Recording::in_memory()
            .capture(&stream)
            .resolve(&owner, None, |_, _| Ok(()))?
            .bind(&[(id.clone(), PortIndex::new(0))].into())?;
        recorder.end(terminal, Some(Tag::ZERO));
        recorder.seal()
    };
    let reference = empty(Terminal::Idle)?;
    let candidate = empty(Terminal::Aborted)?;
    let mut initial = reference.intervals(&stream)?;
    assert!(initial.next().unwrap().value.is_none());
    assert!(initial.next().is_none());
    assert!(candidate.intervals(&stream).is_err());
    assert!(reference
        .compare(&candidate)
        .stream(&stream)?
        .verify()
        .is_err());
    Ok(())
}

#[test]
fn shared_slot_records_each_selected_endpoint() -> Result<()> {
    let owner = Streams::default();
    let source = PortId::new("sensor/frame")?;
    let destination = PortId::new("tracker/frame")?;
    let publication = owner.stream::<u32>(ObservationPoint::Publication(source.clone()));
    let delivery = owner.stream::<u32>(ObservationPoint::Delivery(destination.clone()));
    let slot = PortIndex::new(7);
    let mut recorder = Recording::in_memory()
        .capture(&publication)
        .capture(&delivery)
        .resolve(&owner, None, |_, _| Ok(()))?
        .bind(&[(source, slot), (destination, slot)].into())?;
    recorder.capture_port(PortIndex::new(2), Tag::ZERO, &1u32)?;
    recorder.capture_port(slot, Tag::ZERO, &42u32)?;
    recorder.end(Terminal::Idle, Some(Tag::ZERO));
    let recording = recorder.seal()?;
    for stream in [&publication, &delivery] {
        let events = recording.events(stream)?;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].value, 42);
    }
    Ok(())
}

#[test]
fn histories_preserve_equal_tags_and_reject_regressions() -> Result<()> {
    let owner = Streams::default();
    let id = PortId::new("sensor/frame")?;
    let stream = owner.stream::<u32>(ObservationPoint::Publication(id.clone()));
    let port = PortIndex::new(0);
    let start = || {
        Recording::in_memory()
            .capture(&stream)
            .resolve(&owner, None, |_, _| Ok(()))?
            .bind(&[(id.clone(), port)].into())
    };
    let later = Tag::new(Default::default(), 1);
    let mut recorder = start()?;
    recorder.capture_port(port, later, &1u32)?;
    recorder.capture_port(port, later, &2u32)?;
    recorder.end(Terminal::Idle, Some(later));
    let recording = recorder.seal()?;
    let events = recording.events(&stream)?;
    assert_eq!((events[0].value, events[1].value), (1, 2));

    let mut recorder = start()?;
    recorder.capture_port(port, later, &1u32)?;
    assert!(recorder.capture_port(port, Tag::ZERO, &2u32).is_err());
    recorder.end(Terminal::Idle, Some(later));
    assert!(recorder.seal().is_err());

    let mut recorder = start()?;
    let stop = StopRequest::Graceful {
        delay: Default::default(),
    };
    recorder.accepted_stop(later, stop);
    recorder.accepted_stop(Tag::ZERO, stop);
    recorder.end(Terminal::Graceful, Some(later));
    assert!(recorder.seal().is_err());
    Ok(())
}

#[test]
fn completion_cannot_exceed_the_verification_limit() -> Result<()> {
    let mut recorder = Recording::in_memory()
        .resolve(&Streams::default(), Some(Tag::ZERO), |_, _| Ok(()))?
        .bind(&Default::default())?;
    recorder.end(Terminal::Idle, Some(Tag::new(Default::default(), 1)));
    assert!(recorder.seal().is_err());
    Ok(())
}

#[cfg(feature = "persistence")]
#[test]
fn import_under_fresh_owner() -> Result<()> {
    use boomerang_replay::{
        evidence::{Completion, Event, Import, Manifest},
        PayloadCodec, RecordingBundle,
    };
    let declare = || -> Result<_> {
        let mut owner = Streams::default();
        owner.root("sensor", ("tests.sensor", 1));
        let stream = |name| {
            owner.declare::<u32>(
                ObservationPoint::Publication(PortId::new(name)?),
                "boomerang/u32/v1",
                PayloadCodec::of::<u32>(),
            )
        };
        let streams = [
            stream("sensor/value")?,
            stream("sensor/silent")?,
            stream("sensor/optional")?,
        ];
        Ok((owner, streams))
    };
    let (owner, [foreign, empty, _]) = declare()?;
    let port = PortIndex::new(0);
    let sensor = boomerang_identity::ComponentInstanceId::new("sensor")?;
    let mut recorder = Recording::persistent()
        .capture(&foreign)
        .capture(&empty)
        .finish()
        .with_dependencies(boomerang_replay::DependencySummary {
            application: "tests".parse()?,
            contracts: [(sensor.clone(), ("tests.sensor".into(), 1))].into(),
            roots: [sensor.clone()].into(),
            implementations: [(sensor, "sensor.v1".parse()?)].into(),
            links: vec![],
            relations: vec![],
        })?
        .resolve(&owner, None, |_, _| Ok(()))?
        .bind(
            &[
                (foreign.point().port().clone(), port),
                (empty.point().port().clone(), PortIndex::new(1)),
            ]
            .into(),
        )?;
    for value in [1u32, 2] {
        recorder.capture_port(port, Tag::ZERO, &value)?;
    }
    let later = Tag::new(Default::default(), 1);
    for tag in [Tag::ZERO, later] {
        recorder.accepted_stop(
            tag,
            StopRequest::Graceful {
                delay: Default::default(),
            },
        );
    }
    recorder.end(Terminal::Graceful, Some(later));
    let bundle = RecordingBundle::new(42u32, recorder.seal()?);
    let reference = bundle.history();
    let mut other = Manifest::decode(&bundle.export()?.manifest().encode()?)?;
    other.configuration = boomerang_codec::encode(&43u32)?;
    let mut changed = Import::<u32>::new(&owner, &other)?;
    let (end, evidence) = bundle
        .export()?
        .write_with_dependencies(|event| changed.push(event))?;
    let error = changed
        .finish_with_dependencies(end, None, evidence)
        .err()
        .unwrap();
    assert!(error.to_string().contains("mismatched dependency evidence"));
    let export = bundle.export()?;
    let manifest = Manifest::decode(&export.manifest().encode()?)?;
    let mut events = vec![];
    let end = export.write(|e| {
        events.push((e.tag, e.ordinal, e.payload.to_vec()));
        Ok(())
    })?;
    let mut completion = Completion::decode(&end.encode()?)?;
    let (fresh, [selected, silent, optional]) = declare()?;
    let restore = |end: &Completion, reverse: bool| {
        let mut import = Import::<u32>::new(&fresh, &manifest)?;
        for (i, (tag, ordinal, bytes)) in events.iter().enumerate() {
            import.push(Event {
                point: selected.point(),
                tag: *tag,
                ordinal: *ordinal,
                payload: if reverse { &events[1 - i].2 } else { bytes },
            })?;
        }
        import.finish(end)
    };
    let restored = restore(&completion, false)?;
    assert_eq!(*restored.configuration(), 42);
    let loaded = restored.history();
    assert!(loaded.contains(&silent)?);
    assert!(!loaded.contains(&optional)?);
    assert!(loaded.events(&silent)?.is_empty());
    assert!(loaded.events(&foreign).is_err());
    assert!(loaded.contains(&foreign).is_err());
    assert_eq!(loaded.events(&selected)?, reference.events(&foreign)?);
    assert_eq!(loaded.complete_boundary()?, reference.complete_boundary()?);
    reference.compare(loaded).termination().verify()?;
    completion.requests.reverse();
    assert!(restore(&completion, false).is_err());
    completion.requests.reverse();
    assert!(restore(&completion, true).is_err());
    completion.streams[0].horizon = Tag::ZERO.into();
    assert!(restore(&completion, false).is_err());
    Ok(())
}

#[cfg(feature = "persistence")]
#[test]
fn authored_inputs_preserve_delivery_tags_and_silence() -> Result<()> {
    use boomerang_replay::PayloadCodec;
    let mut owner = Streams::default();
    owner.root("sensor", ("tests.sensor", 1));
    let declare =
        |point| owner.declare::<u32>(point, "boomerang/u32/v1", PayloadCodec::of::<u32>());
    let input = |path| declare(ObservationPoint::Delivery(PortId::new(path)?));
    let frame = input("sensor/frame")?;
    let command = input("sensor/command")?;
    let silent = input("sensor/silent")?;
    let missing = input("sensor/missing")?;
    let output = declare(ObservationPoint::Publication(PortId::new("sensor/result")?))?;
    let later = Tag::new(Default::default(), 1);
    let horizon = Tag::new(Default::default(), 2);
    let select = || Recording::persistent().capture(&frame);
    let mut scenario = select()
        .capture(&command)
        .capture(&silent)
        .scenario(&owner)?;
    scenario.deliver(&frame, Tag::ZERO, 1)?;
    scenario.deliver(&frame, later, 2)?;
    scenario.deliver(&command, Tag::ZERO, 3)?;
    let recording = scenario.finish(horizon)?;
    assert_eq!(recording.scenario_horizon(), Some(horizon));
    assert_eq!(recording.complete_boundary()?, horizon);
    assert!(recording.requested_boundary().is_err());
    assert_eq!(recording.events(&command)?[0].value, 3);
    let mut playback = recording.delivery::<u32>(&owner, frame.point().port())?;
    assert_eq!(playback.take_at(Tag::ZERO), Some(&1));
    assert_eq!(playback.take_at(later), Some(&2));
    assert!(recording
        .delivery::<u32>(&owner, silent.point().port())?
        .next_tag()
        .is_none());
    assert!(recording
        .delivery::<u32>(&owner, missing.point().port())
        .is_err());

    let mut execution = Recording::in_memory()
        .capture(&silent)
        .resolve(&owner, None, |_, _| Ok(()))?
        .bind(&[(silent.point().port().clone(), PortIndex::new(0))].into())?;
    execution.end(Terminal::Idle, Some(horizon));
    assert!(recording
        .compare(&execution.seal()?)
        .stream(&silent)?
        .verify()
        .is_err());
    recording.compare(&recording).stream(&frame)?.verify()?;
    let longer = select().scenario(&owner)?.finish(horizon)?;
    let shorter = select().scenario(&owner)?.finish(later)?;
    assert!(shorter.compare(&longer).stream(&frame)?.verify().is_err());

    assert!(select().capture(&frame).scenario(&owner).is_err());
    assert!(select().capture(&output).scenario(&owner).is_err());
    assert!(select().scenario(&Streams::default()).is_err());
    let unbound = owner.stream::<u32>(frame.point().clone());
    let mut other = Streams::default();
    other.root("sensor", ("tests.sensor", 1));
    let foreign = other.declare::<u32>(
        frame.point().clone(),
        "boomerang/u32/v1",
        PayloadCodec::of::<u32>(),
    )?;
    for invalid in [&missing, &unbound, &foreign, &output] {
        let mut scenario = select().scenario(&owner)?;
        assert!(scenario.deliver(invalid, Tag::ZERO, 1).is_err());
        assert!(scenario.finish(horizon).is_err());
    }
    for tag in [Tag::ZERO, later] {
        let mut scenario = select().scenario(&owner)?;
        scenario.deliver(&frame, later, 1)?;
        assert!(scenario.deliver(&frame, tag, 2).is_err());
        assert!(scenario.finish(horizon).is_err());

        let mut scenario = select().scenario(&owner)?;
        scenario.deliver(&frame, later, 1)?;
        assert!(scenario.finish(tag).is_err());
    }
    Ok(())
}

#[test]
fn intervals_preserve_occurrences_and_silence() -> Result<()> {
    use std::time::Duration;
    let owner = Streams::default();
    let id = PortId::new("sensor/frame")?;
    let stream = owner.stream::<u32>(ObservationPoint::Publication(id.clone()));
    let port = PortIndex::new(0);
    let mut recorder = Recording::in_memory()
        .capture(&stream)
        .resolve(&owner, None, |_, _| Ok(()))?
        .bind(&[(id, port)].into())?;
    let tag = |ms, step| Tag::new(Duration::from_millis(ms), step);
    let tags = [
        Tag::ZERO,
        tag(2, 0),
        tag(2, 0),
        tag(2, 1),
        tag(5, 0),
        tag(9, 0),
    ];
    for (at, value) in tags[1..].iter().zip([7u32, 8, 8, 9]) {
        recorder.capture_port(port, *at, &value)?;
    }
    recorder.end(Terminal::Idle, Some(tags[5]));
    let recording = recorder.seal()?;
    let intervals = recording.intervals(&stream)?.collect::<Vec<_>>();
    assert_eq!(
        intervals
            .iter()
            .map(|i| i.value.copied())
            .collect::<Vec<_>>(),
        [None, Some(7), Some(8), Some(8), Some(9)]
    );
    for ((interval, pair), ms) in intervals.iter().zip(tags.windows(2)).zip([2, 0, 0, 3, 4]) {
        assert_eq!([interval.start, interval.end], pair);
        assert_eq!(interval.duration(), Duration::from_millis(ms));
    }
    Ok(())
}
