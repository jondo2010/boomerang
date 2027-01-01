//! Independent sensor recordings for the two comparison passes.
use super::*;
use boomerang_runtime_types::image::PortIndex;

/// Export two publications with a repeated occurrence and optional silent selection.
fn sensor(first: u32, second: Option<u32>, silent: bool) -> Result<RecordingBundle<u32>> {
    let mut owner = Streams::default();
    owner.root("sensor", ("tests.sensor", 1));
    let stream = |name| {
        owner.declare::<u32>(
            ObservationPoint::Publication(PortId::new(name)?),
            "boomerang/u32/v1",
            PayloadCodec::of::<u32>(),
        )
    };
    let a = stream("sensor/a")?;
    let b = stream("sensor/b")?;
    let c = stream("sensor/c")?;
    let mut capture = Recording::persistent().capture(&a).capture(&b);
    if silent {
        capture = capture.capture(&c);
    }
    let mut recorder = capture
        .finish()
        .resolve(&owner, None, |_, _| Ok(()))?
        .bind(
            &[
                (a.point().port().clone(), PortIndex::new(0)),
                (b.point().port().clone(), PortIndex::new(1)),
                (c.point().port().clone(), PortIndex::new(2)),
            ]
            .into(),
        )?;
    let offset = Duration::from_nanos(70);
    recorder.capture_port(PortIndex::new(0), Tag::new(offset, 1), &first)?;
    for value in [Some(0u32), second].into_iter().flatten() {
        recorder.capture_port(PortIndex::new(1), Tag::new(offset, 0), &value)?;
    }
    recorder.end(Terminal::Idle, Some(Tag::new(offset, 1)));
    Ok(RecordingBundle::new(42u32, recorder.seal()?))
}

/// Scan real envelopes, optionally shortening the last opaque value before sealing its digest.
fn read<C: Facet<'static>>(
    bundle: &RecordingBundle<C>,
    retain: &[usize],
    shorten: bool,
) -> Result<Encoded> {
    let export = bundle.export()?;
    let mut scan = Scan::new(export.manifest(), retain)?;
    let mut progress = Progress::new(&export.manifest().streams[1])?;
    let mut end = export.write(|mut e| {
        if shorten && e.point.port().to_canonical_string() == "sensor/b" {
            if e.ordinal == 1 {
                e.payload = &[];
            }
            progress.accept(e)?;
        }
        scan.push(e)
    })?;
    if shorten {
        end.streams[1].digest = progress.hash.finalize().as_bytes().to_vec();
    }
    scan.finish(end)
}

/// Extract the adapter's rendered divergence.
fn difference(expected: &Encoded, actual: &Encoded) -> Result<String> {
    let ComparisonOutcome::Diverged(diff) = expected.compare(actual)? else {
        anyhow::bail!("expected divergence")
    };
    Ok(diff.to_string())
}

#[test]
fn earliest_encoded_difference() -> Result<()> {
    let reference = sensor(1, Some(1), true)?;
    let expected = read(&reference, &[], false)?;
    let same = read(&sensor(1, Some(1), true)?, &[], false)?;
    let ComparisonOutcome::Equivalent(summary) = expected.compare(&same)? else {
        anyhow::bail!("expected equivalent evidence")
    };
    assert!(summary.to_string().contains("publication sensor/c: 0"));
    for (second, shorten, detail) in [
        (Some(2), false, "payload byte 0, expected 0x01, actual 0x02"),
        (None, false, "expected present, actual absent"),
        (
            Some(1),
            true,
            "payload byte 0, expected 0x01, actual end of payload",
        ),
    ] {
        let candidate = sensor(2, second, true)?;
        let actual = read(&candidate, &[], shorten)?;
        let retain = expected.differing(&actual)?;
        assert_eq!(retain, [0, 1]);
        let left = read(&reference, &retain, false)?;
        assert!(left.compare(&actual).is_err());
        let right = read(&candidate, &retain, shorten)?;
        assert_eq!(
            difference(&left, &right)?,
            format!("Divergence at (70 ns, 0) on publication sensor/b\nOccurrence 1, {detail}")
        );
    }
    Ok(())
}

#[test]
fn termination_evidence() -> Result<()> {
    let run = |first, delay: Option<u64>, step| -> Result<_> {
        let mut bundle = sensor(first, Some(1), true)?;
        let terminal = if let Some(ns) = delay {
            bundle.history.requests.push((
                Tag::ZERO,
                StopRequest::Graceful {
                    delay: Duration::from_nanos(ns),
                },
            ));
            Terminal::Graceful
        } else {
            Terminal::Idle
        };
        bundle.history.end = Some(End::Execution(
            terminal,
            Tag::new(Duration::from_nanos(70), step),
            false,
        ));
        read(&bundle, &[0], false)
    };
    let expected = run(1, Some(1), 1)?;
    for first in [1, 2] {
        assert!(difference(&expected, &run(first, Some(2), 1)?)?.contains("on stop request"));
    }
    let idle = run(1, None, 1)?;
    let later = run(1, None, 2)?;
    assert!(idle.differing(&later)?.is_empty());
    assert!(difference(&idle, &later)?.contains("on shutdown"));
    assert!(difference(&idle, &run(2, None, 2)?)?.contains("on publication sensor/a"));
    Ok(())
}

#[test]
fn incompatible_evidence() -> Result<()> {
    let reference = sensor(1, Some(1), true)?;
    let expected = read(&reference, &[0], false)?;
    let mut changed = sensor(2, Some(1), true)?;
    changed.configuration = 43;
    let other_schema = RecordingBundle::new(42u64, sensor(2, Some(1), true)?.history);
    let fewer = sensor(2, Some(1), false)?;
    for incompatible in [
        read(&changed, &[0], false)?,
        read(&other_schema, &[0], false)?,
        read(&fewer, &[0], false)?,
    ] {
        assert!(expected.differing(&incompatible).is_err());
        assert!(expected.compare(&incompatible).is_err());
    }
    assert!(Scan::new(fewer.export()?.manifest(), &[2]).is_err());
    let mut export = reference.export()?;
    export.manifest.streams[2].version += 1;
    let mut scan = Scan::new(export.manifest(), &[])?;
    let completion = export.write(|event| scan.push(event))?;
    let changed = scan.finish(completion)?;
    assert!(expected.differing(&changed).is_err());
    let mut export = reference.export()?;
    export.manifest.streams[2].schema.encoding = 2;
    assert!(Scan::new(export.manifest(), &[]).is_err());
    Ok(())
}

#[test]
fn oversized_event_invalidates_scan() -> Result<()> {
    let bundle = sensor(1, None, true)?;
    let export = bundle.export()?;
    let mut scan = Scan::new(export.manifest(), &[])?;
    let silent = export.manifest().streams[2].point()?;
    let end = export.write(|event| scan.push(event))?;
    let event = Event {
        point: &silent,
        tag: Tag::ZERO,
        ordinal: 0,
        payload: &vec![0; 64 * 1024 * 1024 + 1],
    };
    assert!(scan.push(event).is_err());
    assert!(scan.finish(end).is_err());
    Ok(())
}

/// Omit a publication from a real export while inspecting only the silent channel.
#[test]
fn inspection_distinguishes_ordinal_gaps_from_count_deficits() -> Result<()> {
    let bundle = sensor(1, Some(1), true)?;
    let point = ObservationPoint::Publication(PortId::new("sensor/b")?);
    let tag = Tag::new(Duration::from_nanos(70), 0);
    for (omitted, location, expected) in [(0, Some(tag), 0), (1, None, 2)] {
        let export = bundle.export()?;
        let mut inspection = Inspect::new(export.manifest(), Some("sensor/c"))?;
        let result = export
            .write(|event| {
                if event.point != &point || event.ordinal != omitted {
                    inspection.push(event)?;
                }
                Ok(())
            })
            .and_then(|end| inspection.finish(FinalEvidence::Execution(end), None, None, None));
        let error = result.err().expect("inspection accepted missing evidence");
        let gaps = error.downcast::<EvidenceGaps>()?;
        let [gap] = gaps.0.as_slice() else {
            anyhow::bail!("expected one gap, got {gaps:?}");
        };
        assert_eq!(gap.point, point);
        assert_eq!(
            (gap.tag, gap.expected, gap.observed),
            (location, expected, 1)
        );
    }
    Ok(())
}
