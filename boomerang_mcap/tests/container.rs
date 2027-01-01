//! Inspect the storage contract with the independent MCAP reader.
use anyhow::Result;
use boomerang_identity::{
    ApplicationId, ComponentInstanceId, ImplementationId, ObservationPoint, PortId,
};
use boomerang_mcap::{ComparisonOutcome, Mcap};
use boomerang_replay::{
    DependencyPath, DependencySummary, PayloadCodec, Recording, RecordingBundle, RootLink, Streams,
};
use boomerang_runtime::{sched::machine::Terminal, time::Tag};
use boomerang_runtime_types::image::PortIndex;
use std::time::Duration;

/// Record two occurrences at one tag and one at the next microstep.
fn fixture(second: u32) -> Result<(Streams, RecordingBundle<u32>)> {
    history(second, None)
}

fn history(second: u32, dependency_input: Option<&str>) -> Result<(Streams, RecordingBundle<u32>)> {
    let mut owner = Streams::default();
    owner.root("sensor", ("tests.sensor", 1));
    let declare = |name| {
        owner.declare::<u32>(
            ObservationPoint::Publication(PortId::new(name)?),
            "boomerang/u32/v1",
            PayloadCodec::of::<u32>(),
        )
    };
    let frame = declare("sensor/frame")?;
    let request = declare("sensor/request")?;
    let port = PortIndex::new(0);
    let mut capture = Recording::persistent()
        .capture(&frame)
        .capture(&request)
        .finish();
    if let Some(path) = dependency_input {
        let sensor = ComponentInstanceId::new("sensor")?;
        let peer = ComponentInstanceId::new("peer")?;
        let input = PortId::new(path)?;
        capture = capture.with_dependencies(DependencySummary {
            application: ApplicationId::new("test")?,
            contracts: [
                (sensor.clone(), ("tests.sensor".into(), 1)),
                (peer.clone(), ("tests.peer".into(), 1)),
            ]
            .into(),
            roots: [sensor.clone()].into(),
            implementations: [(sensor.clone(), ImplementationId::new("sensor.v1")?)].into(),
            links: vec![
                RootLink {
                    from: peer.clone(),
                    to: sensor.clone(),
                    publication: PortId::new("peer/data")?,
                    delivery: input.clone(),
                    delay: Some(Duration::ZERO),
                },
                RootLink {
                    from: sensor,
                    to: peer,
                    publication: frame.point().port().clone(),
                    delivery: PortId::new("peer/frame")?,
                    delay: None,
                },
            ],
            relations: vec![DependencyPath {
                source: input,
                target: frame.point().port().clone(),
                delays: vec![Duration::from_millis(5), Duration::ZERO],
            }],
        })?;
    }
    let mut recorder = capture.resolve(&owner, None, |_, _| Ok(()))?.bind(
        &[
            (frame.point().port().clone(), port),
            (request.point().port().clone(), PortIndex::new(1)),
        ]
        .into(),
    )?;
    let tag = |step| Tag::new(Duration::from_nanos(70), step);
    for (step, value) in [(0, 12345), (0, second), (1, 12345)] {
        recorder.capture_port(port, tag(step), &value)?;
    }
    recorder.end(Terminal::Idle, Some(tag(1)));
    Ok((owner, RecordingBundle::new(1u32, recorder.seal()?)))
}

#[test]
fn indexed_logical_events() -> Result<()> {
    let (_, bundle) = fixture(12345)?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("history.mcap");
    Mcap::write(&path, &bundle)?;
    let data = std::fs::read(path)?;
    let summary = mcap::Summary::read(&data)?.unwrap();
    assert_eq!(summary.attachment_indexes.len(), 2);
    assert!(!summary.chunk_indexes.is_empty());
    let channel = |path| summary.channels.values().find(|c| c.topic == path).unwrap();
    let frame = channel("sensor/frame");
    let request = channel("sensor/request");
    assert_eq!(
        frame.schema.as_ref().unwrap().id,
        request.schema.as_ref().unwrap().id
    );
    assert_ne!(frame.id, request.id);
    assert_eq!(frame.metadata["publish_time"], "log_time");
    let expected_payload = boomerang_codec::encode(&12345u32)?;
    let messages = mcap::MessageStream::new(&data)?.collect::<Result<Vec<_>, _>>()?;
    assert_eq!(messages.len(), 3);
    for (message, (seq, step, ordinal)) in
        messages.iter().zip([(0, 0u64, 0u64), (1, 0, 1), (2, 1, 0)])
    {
        assert_eq!(message.channel.id, frame.id);
        assert_eq!(
            (message.sequence, message.log_time, message.publish_time),
            (seq, 70, 70)
        );
        assert_eq!(message.data[0], 1);
        assert_eq!(&message.data[1..17], &70u128.to_le_bytes());
        assert_eq!(&message.data[17..25], &step.to_le_bytes());
        assert_eq!(&message.data[25..33], &ordinal.to_le_bytes());
        assert_eq!(&message.data[33..], expected_payload.as_slice());
    }
    Ok(())
}

#[test]
fn streaming_publication_replaces_only_after_completion() -> Result<()> {
    let (owner, bundle) = fixture(42)?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("session.mcap");
    std::fs::write(&path, b"prior")?;

    let frame = owner.declare::<u32>(
        ObservationPoint::Publication(PortId::new("sensor/frame")?),
        "boomerang/u32/v1",
        PayloadCodec::of::<u32>(),
    )?;
    let invalid = Recording::persistent()
        .configuration(&1u32)
        .capture(&frame)
        .profiles(vec![("invalid".to_owned(), vec!["missing".to_owned()])])
        .write_to(Mcap::create(&path)?)
        .resolve(&owner, None, |_, _| Ok(()))
        .and_then(|capture| {
            capture.bind(&[(frame.point().port().clone(), PortIndex::new(0))].into())
        })
        .and_then(|mut recorder| recorder.start_streaming(|| {}));
    assert!(invalid.is_err());
    let empty = |limit: u64| -> Result<_> {
        let mut recorder = Recording::persistent()
            .configuration(&1u32)
            .capture(&frame)
            .write_to(Mcap::create(&path)?.file_bytes(limit))
            .resolve(&owner, None, |_, _| Ok(()))?
            .bind(&[(frame.point().port().clone(), PortIndex::new(0))].into())?;
        recorder.start_streaming(|| {})?;
        recorder.end(Terminal::Idle, Some(Tag::ZERO));
        Ok(recorder)
    };
    let minimum = empty(u64::MAX)?.finish_streaming()?.bytes;
    assert!(empty(minimum - 1).is_err());
    std::fs::write(&path, b"prior")?;
    let limited = |path: &std::path::Path, limit: u64| -> Result<_> {
        let port = PortIndex::new(0);
        let mut recorder = Recording::persistent()
            .configuration(&1u32)
            .capture(&frame)
            .write_to(Mcap::create(path)?.file_bytes(limit))
            .resolve(&owner, None, |_, _| Ok(()))?
            .bind(&[(frame.point().port().clone(), port)].into())?;
        recorder.start_streaming(|| {})?;
        for event in bundle.history().events(&frame)? {
            recorder.capture_port(port, event.tag, &event.value)?;
        }
        recorder.end(Terminal::Idle, Some(bundle.history().complete_boundary()?));
        Ok(recorder)
    };
    let open = |path: &std::path::Path| limited(path, u64::MAX);
    assert!(limited(&path, 1).is_err());
    drop(open(&path)?);
    assert_eq!(std::fs::read(&path)?, b"prior");
    assert_eq!(std::fs::read_dir(dir.path())?.count(), 1);

    // A directory created during execution prevents the final rename.
    let blocked = dir.path().join("blocked.mcap");
    let writer = open(&blocked)?;
    std::fs::create_dir(&blocked)?;
    let error = writer.finish_streaming().unwrap_err();
    assert!(error.to_string().contains("blocked.mcap"));
    assert!(blocked.is_dir());
    assert_eq!(std::fs::read_dir(dir.path())?.count(), 2);

    let writer = open(&path)?;
    assert_eq!(std::fs::read(&path)?, b"prior");
    let report = writer.finish_streaming()?;
    assert_eq!(report.bytes, path.metadata()?.len());
    assert_eq!(report.peak_index_bytes, 16 << 20);
    assert_eq!(
        limited(&path, report.bytes)?.finish_streaming()?.bytes,
        report.bytes
    );
    let previous = std::fs::read(&path)?;
    assert!(limited(&path, report.bytes - 1)?
        .finish_streaming()
        .is_err());
    assert_eq!(std::fs::read(&path)?, previous);
    assert_eq!(std::fs::read_dir(dir.path())?.count(), 2);
    let data = std::fs::read(&path)?;
    let summary = mcap::Summary::read(&data)?.unwrap();
    assert_eq!(summary.attachment_indexes.len(), 2);
    assert_eq!(summary.chunk_indexes.len(), 1);
    let chunk = &summary.chunk_indexes[0];
    assert!(chunk.compression.is_empty());
    let indexes = summary.read_message_indexes(&data, chunk)?;
    let messages = indexes.values().next().unwrap();
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[0].offset, 0);
    for entry in messages {
        assert_eq!(entry.log_time, 70);
        assert_eq!(
            data[(chunk.compressed_data_offset()? + entry.offset) as usize],
            mcap::records::op::MESSAGE
        );
    }
    let restored = Mcap::open(&path)?.load::<u32>(&owner)?;
    assert_eq!(*restored.configuration(), 1);
    assert_eq!(
        restored.history().events(&frame)?,
        bundle.history().events(&frame)?
    );
    Ok(())
}

#[test]
fn bounded_index_rollover_and_exhaustion() -> Result<()> {
    use boomerang_replay::streaming::Overload;
    let (owner, _) = fixture(42)?;
    let frame = owner.declare::<u32>(
        ObservationPoint::Publication(PortId::new("sensor/frame")?),
        "boomerang/u32/v1",
        PayloadCodec::of::<u32>(),
    )?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("session.mcap");
    let run = |path: &std::path::Path, limit, count: u32, policy| -> Result<_> {
        let port = PortIndex::new(0);
        let mut recorder = Recording::persistent()
            .configuration(&1u32)
            .capture(&frame)
            .on_overload(policy)
            .write_to(
                Mcap::create(path)?
                    .index_bytes(limit)
                    .compression(boomerang_mcap::Compression::Zstd),
            )
            .resolve(&owner, None, |_, _| Ok(()))?
            .bind(&[(frame.point().port().clone(), port)].into())?;
        recorder.start_streaming(|| {})?;
        for value in 0..count {
            recorder.capture_port(port, Tag::ZERO, &value)?;
        }
        recorder.end(Terminal::Idle, Some(Tag::ZERO));
        recorder.finish_streaming()
    };

    // An invalid budget takes precedence over opening a nonexistent directory.
    let invalid = run(&dir.path().join("missing/file"), 0, 0, Overload::FailStop).unwrap_err();
    assert!(invalid.to_string().contains("index_bytes"));
    let report = run(&path, 1024, 30, Overload::FailStop)?;
    assert_eq!(report.peak_index_bytes, 1024);
    let prior = std::fs::read(&path)?;
    let summary = mcap::Summary::read(&prior)?.unwrap();
    assert!(summary.chunk_indexes.len() > 1);
    assert!(summary
        .chunk_indexes
        .iter()
        .any(|c| c.compression == "zstd"));
    assert_eq!(
        mcap::MessageStream::new(&prior)?
            .collect::<Result<Vec<_>, _>>()?
            .len(),
        30
    );
    // All 30 publications share one tag. A partial group cannot make progress.
    assert!(Mcap::open(&path)?
        .buffer_bytes(256)
        .stream::<u32>(&owner)
        .is_err());
    Mcap::open(&path)?.stream::<u32>(&owner)?;
    Mcap::inspect(&path, None)?;
    Mcap::compare(&path, &path)?;
    let chunk = &summary.chunk_indexes[0];
    let index = usize::try_from(*chunk.message_index_offsets.values().next().unwrap())?;
    let start = usize::try_from(chunk.chunk_start_offset)?;
    let footer = prior.len() - 8 - 29;
    let summary_start = usize::try_from(u64::from_le_bytes(
        prior[footer + 9..footer + 17].try_into()?,
    ))?;
    for (offset, value) in [(index + 23, 1u64), (start + 25, 1), (start + 25, 129 << 20)] {
        let mut changed = prior.clone();
        changed[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
        let crc = crc32fast::hash(&changed[..summary_start - 13]);
        changed[summary_start - 4..summary_start].copy_from_slice(&crc.to_le_bytes());
        std::fs::write(&path, changed)?;
        assert!(Mcap::open(&path)?.stream::<u32>(&owner).is_err());
    }
    std::fs::write(&path, &prior)?;
    assert_eq!(
        Mcap::open(&path)?
            .load::<u32>(&owner)?
            .history()
            .events(&frame)?
            .len(),
        30
    );
    for policy in [
        Overload::FailStop,
        Overload::Backpressure,
        Overload::Continue,
    ] {
        let result = run(&path, 1024, 300, policy);
        let error = if policy == Overload::Continue {
            let report = result?;
            assert_eq!(report.bytes, 0);
            report.failure.unwrap()
        } else {
            result.unwrap_err().to_string()
        };
        assert!(
            error.contains("index_bytes") && error.contains("1024"),
            "{error}"
        );
        assert_eq!(std::fs::read(&path)?, prior);
        assert_eq!(std::fs::read_dir(dir.path())?.count(), 1);
    }
    Ok(())
}

#[test]
fn load_round_trip() -> Result<()> {
    let (_, bundle) = history(12345, Some("sensor/input"))?;
    let (app, legacy) = fixture(12345)?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("history.mcap");
    Mcap::write(&path, &bundle)?;
    let (original, digest) = Mcap::open(&path)?.load_with_digest::<u32>(&app)?;
    assert_eq!(digest, *blake3::hash(&std::fs::read(&path)?).as_bytes());
    assert_eq!(original.parent_digest(), None);
    let child = dir.path().join("child.mcap");
    assert_eq!(original.recorded_override::<u32>()?, None);
    Mcap::write(
        &child,
        &original.with_parent(digest).with_override(&200u32)?,
    )?;
    assert!(matches!(
        Mcap::compare(&path, &child)?,
        ComparisonOutcome::Equivalent(_)
    ));
    let file = Mcap::inspect(&child, Some("sensor/frame"))?;
    let info = file.recording;
    assert_eq!(info.parent, Some(digest));
    assert!(info.override_schema.is_some());
    assert_eq!(
        info.dependencies.as_deref(),
        bundle.history().dependencies()
    );
    let frame_info = &info.streams[0];
    let details = frame_info.occurrences.as_ref().unwrap();
    let size = boomerang_codec::encode(&12345u32)?.len();
    assert_eq!(
        details
            .iter()
            .map(|e| (
                e.tag.offset().as_nanos(),
                e.tag.microstep(),
                e.ordinal,
                e.bytes
            ))
            .collect::<Vec<_>>(),
        [(70, 0, 0, size), (70, 0, 1, size), (70, 1, 0, size)]
    );
    assert_eq!(frame_info.first, Some(details[0].tag));
    assert_eq!(frame_info.last, Some(details[2].tag));
    let inactive = &info.streams[1];
    assert_eq!(inactive.count, 0);
    assert_eq!((inactive.first, inactive.last), (None, None));
    assert!(inactive.occurrences.is_none());
    let loaded = Mcap::open(&child)?.load::<u32>(&app)?;
    assert_eq!(loaded.parent_digest(), Some(digest));
    assert_eq!(*loaded.configuration(), 1);
    let frame = app.declare::<u32>(
        ObservationPoint::Publication(PortId::new("sensor/frame")?),
        "boomerang/u32/v1",
        PayloadCodec::of::<u32>(),
    )?;
    assert_eq!(loaded.history().events(&frame)?.len(), 3);
    assert_eq!(
        loaded.history().dependencies(),
        bundle.history().dependencies()
    );
    let silent = app.declare::<u32>(
        ObservationPoint::Publication(PortId::new("sensor/request")?),
        "boomerang/u32/v1",
        PayloadCodec::of::<u32>(),
    )?;
    assert!(loaded.history().events(&silent)?.is_empty());
    Mcap::write(&child, &legacy)?;
    assert!(Mcap::open(&child)?
        .load::<u32>(&app)?
        .history()
        .dependencies()
        .is_none());
    assert!(matches!(
        Mcap::compare(&path, &child)?,
        ComparisonOutcome::Equivalent(_)
    ));
    let payloads = |file| -> Result<Vec<_>> {
        Ok(mcap::MessageStream::new(&std::fs::read(file)?)?
            .map(|event| event.map(|message| message.data.into_owned()))
            .collect::<Result<_, _>>()?)
    };
    assert_eq!(payloads(&path)?, payloads(&child)?);
    assert_eq!(loaded.recorded_override::<u32>()?, Some(200));
    assert!(loaded.recorded_override::<u64>().is_err());
    assert!(loaded.with_override(&201u32).is_err());
    Ok(())
}

/// A change to the second occurrence at one tag requires diagnostic histories.
#[test]
fn repeated_tag_divergence() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let reference = dir.path().join("reference.mcap");
    let candidate = dir.path().join("candidate.mcap");
    Mcap::write(&reference, &fixture(12345)?.1)?;
    Mcap::write(&candidate, &fixture(12346)?.1)?;
    let ComparisonOutcome::Diverged(difference) = Mcap::compare(reference, candidate)? else {
        panic!("expected a difference at the second occurrence");
    };
    assert!(difference.to_string().contains("Occurrence 1,"));
    Ok(())
}

#[test]
fn invalid_evidence() -> Result<()> {
    let (_, contradictory) = history(12345, Some("sensor/request"))?;
    let error = contradictory
        .export()?
        .write_with_dependencies(|_| Ok(()))
        .err()
        .expect("recorded publication cannot be a dependency input");
    assert!(
        error
            .to_string()
            .contains("incompatible dependency direction at sensor/request"),
        "{error:#}"
    );

    let (app, bundle) = fixture(12345)?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("history.mcap");
    Mcap::write(&path, &bundle)?;
    let error = Mcap::open(&path)?.load::<u64>(&app).err().unwrap();
    assert!(format!("{error:#}").contains("incompatible configuration schema"));
    let bytes = std::fs::read(&path)?;
    let summary = mcap::Summary::read(&bytes)?.unwrap();
    let chunk = usize::try_from(summary.chunk_indexes[0].chunk_start_offset)?;
    let mut corrupt = bytes.clone();
    // Flip a bit in the stored uncompressed CRC after the record header, timestamps and size.
    corrupt[chunk + 9 + 24] ^= 1;
    std::fs::write(&path, corrupt)?;
    assert!(Mcap::inspect(&path, Some("sensor/request")).is_err());
    let error = Mcap::open(&path)?.load::<u32>(&app).err().unwrap();
    assert!(format!("{error:#}").contains("corrupt chunk"));
    std::fs::write(&path, &bytes[..chunk + 10])?;
    assert!(Mcap::open(&path)?.load::<u32>(&app).is_err());

    let manifest = bundle.export()?.manifest().encode()?;
    let end = bundle.export()?.write(|_| Ok(()))?.encode()?;
    let completion = ("boomerang.completion.v1", end.as_slice());
    let graph = |value| -> Result<_> {
        history(value, Some("sensor/input"))?
            .1
            .export()?
            .write_with_dependencies(|_| Ok(()))?
            .1
            .unwrap()
            .encode()
    };
    let valid = graph(12345)?;
    let changed = graph(12346)?;
    let name = "boomerang.dependencies.v1";
    let dependency = (name, valid.as_slice());
    for (attachments, reason) in [
        (
            vec![(name, changed.as_slice()), completion],
            "mismatched dependency evidence",
        ),
        (
            vec![dependency, dependency, completion],
            "requires one execution completion",
        ),
        (
            vec![(name, &valid[..1]), completion],
            "corrupt recording metadata",
        ),
    ] {
        rewrite(&path, &bytes, &manifest, None, &[], &attachments)?;
        for error in [
            Mcap::open(&path)?.load::<u32>(&app).err().unwrap(),
            Mcap::compare(&path, &path).err().unwrap(),
        ] {
            assert!(format!("{error:#}").contains(reason), "{error:#}");
        }
    }
    rewrite(&path, &bytes, &manifest, None, &[], &[])?;
    assert!(Mcap::compare(&path, &path).is_err());
    assert!(mcap::Summary::read(&std::fs::read(&path)?)?.is_some());
    let error = Mcap::open(&path)?.load::<u32>(&app).err().unwrap();
    assert!(
        format!("{error:#}").contains("missing completion"),
        "{error:#}"
    );
    Ok(())
}

#[test]
fn authored_scenarios() -> Result<()> {
    let mut owner = Streams::default();
    owner.root("sensor", ("tests.sensor", 1));
    let input = |name| {
        owner.declare::<u32>(
            ObservationPoint::Delivery(PortId::new(name)?),
            "boomerang/u32/v1",
            PayloadCodec::of::<u32>(),
        )
    };
    let frame = input("sensor/frame")?;
    let silent = input("sensor/silent")?;
    let capture = || Recording::persistent().capture(&frame).capture(&silent);
    let tag = |step| Tag::new(Duration::from_nanos(70), step);
    let scenario = |value, horizon| -> Result<_> {
        let mut builder = capture().scenario(&owner)?;
        builder.deliver(&frame, tag(0), value)?;
        Ok(RecordingBundle::new(1u32, builder.finish(horizon)?))
    };
    let dir = tempfile::tempdir()?;
    let reference = dir.path().join("scenario.mcap");
    let candidate = dir.path().join("candidate.mcap");
    let horizon = tag(1);
    Mcap::write(&reference, &scenario(1, horizon)?)?;
    let (loaded, digest) = Mcap::open(&reference)?.load_with_digest::<u32>(&owner)?;
    assert_eq!(loaded.history().scenario_horizon(), Some(horizon));
    assert_eq!(
        Mcap::inspect(&reference, None)?.recording.end,
        boomerang_mcap::InspectionEnd::Scenario(horizon)
    );
    assert!(loaded.history().requested_boundary().is_err());
    assert_eq!(loaded.history().events(&frame)?[0].value, 1);
    assert!(loaded.history().events(&silent)?.is_empty());
    // Navigation must match actual message boundaries before effects, even with a valid data CRC.
    let original = std::fs::read(&reference)?;
    let summary = mcap::Summary::read(&original)?.unwrap();
    let chunk = &summary.chunk_indexes[0];
    let index = usize::try_from(*chunk.message_index_offsets.values().next().unwrap())?;
    let message_offset = index + 9 + 6 + 8;
    let mut changed = original.clone();
    changed[message_offset] ^= 1;
    let footer = original.len() - 8 - 29;
    let summary_start = usize::try_from(u64::from_le_bytes(
        original[footer + 9..footer + 17].try_into()?,
    ))?;
    let crc = crc32fast::hash(&changed[..summary_start - 13]);
    changed[summary_start - 4..summary_start].copy_from_slice(&crc.to_le_bytes());
    std::fs::write(&candidate, &changed)?;
    Mcap::open(&candidate)?.load::<u32>(&owner)?;
    let rejected = Mcap::open(&candidate)?.stream::<u32>(&owner).err().unwrap();
    assert!(
        rejected.to_string().contains("message index"),
        "{rejected:#}"
    );

    // A valid summary CRC cannot make a group point at a different record.
    let mut changed = original.clone();
    let group = usize::try_from(u64::from_le_bytes(
        original[footer + 17..footer + 25].try_into()?,
    ))?;
    assert_eq!(original[group], mcap::records::op::SUMMARY_OFFSET);
    changed[group + 10] ^= 1;
    let crc = crc32fast::hash(&changed[summary_start..footer + 25]);
    changed[footer + 25..footer + 29].copy_from_slice(&crc.to_le_bytes());
    std::fs::write(&candidate, &changed)?;
    Mcap::open(&candidate)?.load::<u32>(&owner)?;
    let rejected = Mcap::open(&candidate)?.stream::<u32>(&owner).err().unwrap();
    assert!(
        rejected.to_string().contains("summary group offset"),
        "{rejected:#}"
    );

    // A replacement chunk CRC cannot override the value checked during preflight.
    use boomerang_replay::DeliverySource;
    let start = usize::try_from(chunk.chunk_start_offset)?;
    let end = start + usize::try_from(chunk.chunk_length)?;
    for mutate_index in [true, false] {
        std::fs::write(&candidate, &original)?;
        let indexed = Mcap::open(&candidate)?.stream::<u32>(&owner)?;
        let cursor = indexed.cursor(&owner, frame.point().port(), std::any::TypeId::of::<u32>())?;
        let worker = cursor.prefetch().unwrap();
        let mut corrupt = original.clone();
        if mutate_index {
            corrupt[message_offset] ^= 1;
        } else {
            corrupt[end - 1] ^= 1;
            let crc = crc32fast::hash(&corrupt[start + 49..end]);
            corrupt[start + 33..start + 37].copy_from_slice(&crc.to_le_bytes());
        }
        std::fs::write(&candidate, corrupt)?;
        let error = worker.start(Box::new(|| {})).unwrap_err();
        worker.stop();
        assert!(error.to_string().contains("changed"), "{error:#}");
    }
    Mcap::write(&candidate, &loaded)?;
    let ComparisonOutcome::Equivalent(summary) = Mcap::compare(&reference, &candidate)? else {
        anyhow::bail!("expected identical scenarios")
    };
    assert!(summary.to_string().contains("scenario horizon"));
    assert!(summary.to_string().contains("delivery sensor/silent: 0"));
    for (value, difference) in [
        (1, "(70 ns, 1) on scenario horizon"),
        (2, "(70 ns, 0) on delivery sensor/frame"),
    ] {
        Mcap::write(&candidate, &scenario(value, tag(2))?)?;
        let ComparisonOutcome::Diverged(diff) = Mcap::compare(&reference, &candidate)? else {
            anyhow::bail!("expected divergence")
        };
        assert!(diff.to_string().contains(difference), "{diff}");
    }
    let mut execution = capture()
        .finish()
        .resolve(&owner, None, |_, _| Ok(()))?
        .bind(
            &[
                (frame.point().port().clone(), PortIndex::new(0)),
                (silent.point().port().clone(), PortIndex::new(1)),
            ]
            .into(),
        )?;
    execution.capture_port(PortIndex::new(0), tag(0), &1u32)?;
    execution.end(Terminal::Idle, Some(horizon));
    Mcap::write(&candidate, &RecordingBundle::new(1u32, execution.seal()?))?;
    assert!(Mcap::compare(&reference, &candidate).is_err());
    assert!(Mcap::write(&reference, &loaded.with_parent(digest)).is_err());
    assert_eq!(*blake3::hash(&std::fs::read(reference)?).as_bytes(), digest);
    Ok(())
}

/// Rebuild a valid container around the specified evidence, independently of the adapter.
fn rewrite(
    path: &std::path::Path,
    bytes: &[u8],
    manifest: &[u8],
    parent: Option<[u8; 32]>,
    overrides: &[&[u8]],
    ends: &[(&str, &[u8])],
) -> Result<()> {
    let summary = mcap::Summary::read(bytes)?.unwrap();
    let mut writer = mcap::WriteOptions::new()
        .compression(None)
        .create(std::fs::File::create(path)?)?;
    let protected = |name: &str, bytes: &[u8]| {
        let mut data = blake3::derive_key(name, bytes).to_vec();
        data.extend_from_slice(bytes);
        mcap::Attachment {
            name: name.to_owned(),
            media_type: "application/vnd.boomerang.evidence.v1".into(),
            create_time: 0,
            log_time: 0,
            data: data.into(),
        }
    };
    writer.attach(&protected("boomerang.manifest.v1", manifest))?;
    if let Some(parent) = parent {
        writer.attach(&protected("boomerang.parent.blake3.v1", &parent))?;
    }
    for payload in overrides {
        writer.attach(&protected("boomerang.override.v1", payload))?;
    }
    for channel in summary.channels.values() {
        let schema = channel.schema.as_ref().unwrap();
        let id = writer.add_schema(&schema.name, &schema.encoding, &schema.data)?;
        writer.add_channel_with_id(
            channel.id,
            id,
            &channel.topic,
            &channel.message_encoding,
            &channel.metadata,
        )?;
    }
    for message in mcap::MessageStream::new(bytes)? {
        writer.write(&message?)?;
    }
    for &(name, bytes) in ends {
        writer.attach(&protected(name, bytes))?;
    }
    writer.finish()?;
    Ok(())
}

#[test]
fn invalid_scenario_evidence() -> Result<()> {
    use boomerang_replay::evidence::{FinalEvidence, ScenarioCompletion};
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("history.mcap");
    let scenario = "boomerang.scenario.v1";
    let (owner, execution) = fixture(12345)?;
    Mcap::write(&path, &execution)?;
    let bytes = std::fs::read(&path)?;
    let manifest = execution.export()?.manifest().encode()?;
    let end = execution.export()?.write(|_| Ok(()))?;
    let publication = ScenarioCompletion {
        horizon: end.boundary,
        streams: end.streams,
    }
    .encode()?;
    rewrite(
        &path,
        &bytes,
        &manifest,
        None,
        &[],
        &[(scenario, &publication)],
    )?;
    let error = Mcap::open(&path)?.load::<u32>(&owner).err().unwrap();
    assert!(
        format!("{error:#}").contains("requires a delivery"),
        "{error:#}"
    );

    let history = Recording::persistent()
        .scenario(&owner)?
        .finish(Tag::ZERO)?;
    let bundle = RecordingBundle::new(1u32, history);
    Mcap::write(&path, &bundle)?;
    let bytes = std::fs::read(&path)?;
    let export = bundle.export()?;
    let manifest = export.manifest().encode()?;
    let FinalEvidence::Scenario(end) = export.write_evidence(|_| Ok(()))? else {
        anyhow::bail!("expected scenario evidence")
    };
    let payload = end.encode()?;
    let completion = (scenario, payload.as_slice());
    let change = execution
        .with_override(&200u32)?
        .override_evidence()
        .unwrap()
        .encode()?;
    let valid = change.as_slice();
    for (overrides, ends, reason) in [
        (
            vec![valid],
            vec![completion],
            "scenario cannot have an override",
        ),
        (
            vec![valid, valid],
            vec![completion],
            "unexpected completion attachment",
        ),
        (
            vec![&valid[..1]],
            vec![completion],
            "corrupt recording metadata",
        ),
        (
            vec![],
            vec![completion, ("boomerang.override.v1", valid)],
            "must end the data section",
        ),
    ] {
        rewrite(&path, &bytes, &manifest, None, &overrides, &ends)?;
        for error in [
            Mcap::open(&path)?.load::<u32>(&owner).err().unwrap(),
            Mcap::compare(&path, &path).err().unwrap(),
        ] {
            assert!(format!("{error:#}").contains(reason), "{error:#}");
        }
    }
    for (parent, ends, expected) in [
        (Some([1; 32]), vec![completion], "cannot have a parent"),
        (
            None,
            vec![completion, completion],
            "must end the data section",
        ),
    ] {
        rewrite(&path, &bytes, &manifest, parent, &[], &ends)?;
        let error = Mcap::compare(&path, &path).err().unwrap();
        assert!(format!("{error:#}").contains(expected), "{error:#}");
    }
    Ok(())
}

#[test]
fn indexed_chunks_fall_back_to_raw_for_incompressible_data() -> Result<()> {
    #[derive(Clone, facet::Facet)]
    struct Pixels(Vec<u8>);
    impl boomerang_replay::PersistentPayload for Pixels {}
    let mut owner = Streams::default();
    owner.root("sensor", ("tests.sensor", 1));
    let stream = owner.declare::<Pixels>(
        ObservationPoint::Publication(PortId::new("sensor/frame")?),
        "test/pixels/v1",
        PayloadCodec::of::<Pixels>(),
    )?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("mixed.mcap");
    let port = PortIndex::new(0);
    let mut recorder = Recording::persistent()
        .configuration(&1u32)
        .capture(&stream)
        .write_to(
            Mcap::create(&path)?
                .index_bytes(1024)
                .compression(boomerang_mcap::Compression::Zstd),
        )
        .resolve(&owner, None, |_, _| Ok(()))?
        .bind(&[(stream.point().port().clone(), port)].into())?;
    recorder.start_streaming(|| {})?;
    let mut noise = blake3::Hasher::new().finalize_xof();
    let mut pixels = Pixels(vec![0; 64 << 10]);
    for i in 0..32 {
        if i >= 16 {
            noise.fill(&mut pixels.0);
        }
        recorder.capture_port(port, Tag::ZERO, &pixels)?;
    }
    recorder.end(Terminal::Idle, Some(Tag::ZERO));
    recorder.finish_streaming()?;
    let file = std::fs::read(&path)?;
    let chunks = mcap::Summary::read(&file)?.unwrap().chunk_indexes;
    assert!(chunks.iter().any(|c| c.compression == "zstd"));
    assert!(chunks.iter().any(|c| c.compression.is_empty()));
    Mcap::open(&path)?.stream::<u32>(&owner)?;
    Ok(())
}
