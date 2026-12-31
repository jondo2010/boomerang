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
