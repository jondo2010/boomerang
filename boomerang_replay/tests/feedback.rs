//! Online checks use accepted values and proven absence only.
#![cfg(feature = "persistence")]
use anyhow::Result;
use boomerang_identity::{ObservationPoint, PortId};
use boomerang_replay::{
    Checks, Decision, DependencyPath, FeedbackPolicy, OnDifference, PayloadCodec, Recording,
    Stream, Streams, Validation, Validity,
};
use boomerang_runtime::{sched::machine::Terminal, time::Tag};
use boomerang_runtime_types::image::PortIndex;
use std::time::Duration;

fn step(n: u64) -> Tag {
    Tag::new(Duration::ZERO, n)
}
fn port(n: u32) -> PortIndex {
    PortIndex::new(n)
}

struct Fixture {
    owner: Streams,
    sources: [Stream<u32>; 2],
    reference: Recording,
    paths: [DependencyPath; 2],
}
impl Fixture {
    fn new() -> Result<Self> {
        let mut owner = Streams::default();
        owner.root("ctrl", ("tests.ctrl", 1));
        let declare = |name| {
            owner.declare::<u32>(
                ObservationPoint::Publication(PortId::new(name)?),
                "u32",
                PayloadCodec::of::<u32>(),
            )
        };
        let sources = [declare("ctrl/z")?, declare("ctrl/a")?];
        let mut recorder = Recording::persistent()
            .capture(&sources[0])
            .capture(&sources[1])
            .finish()
            .resolve(&owner, None, |_, _| Ok(()))?
            .bind(
                &[
                    (sources[0].point().port().clone(), port(0)),
                    (sources[1].point().port().clone(), port(1)),
                ]
                .into(),
            )?;
        for n in 0..2 {
            for (at, v) in [(1, 1u32), (1, 2), (3, 3)] {
                recorder.capture_port(port(n), step(at), &v)?;
            }
        }
        recorder.end(Terminal::Idle, Some(Tag::new(Duration::from_secs(1), 0)));
        let paths = [
            DependencyPath {
                source: sources[0].point().port().clone(),
                target: PortId::new("ctrl/reply")?,
                delays: vec![],
            },
            DependencyPath {
                source: sources[1].point().port().clone(),
                target: PortId::new("ctrl/camera")?,
                delays: vec![Duration::from_millis(2), Duration::ZERO],
            },
        ];
        Ok(Self {
            owner,
            sources,
            reference: recorder.seal()?,
            paths,
        })
    }
    fn checks(
        &self,
        feedback: FeedbackPolicy,
        compare: Option<OnDifference>,
    ) -> Result<Validation> {
        let mut checks = Checks::new(&self.reference);
        if compare.is_some() {
            for s in &self.sources {
                checks.compare(s)?;
            }
        }
        checks.bind(
            &self.owner,
            &[
                (self.paths[0].source.clone(), port(0)),
                (self.paths[1].source.clone(), port(1)),
            ]
            .into(),
            self.paths.iter().map(|p| &p.target),
            &self.paths,
            feedback,
            compare.unwrap_or_default(),
        )
    }
}

#[test]
fn ordered_occurrences_and_skipped_microsteps() -> Result<()> {
    let f = Fixture::new()?;
    for (values, at, ordinal, expected, actual) in [
        (vec![(1, 1), (1, 9)], 1, 2, Some(2), Some(9)),
        (vec![(1, 1), (1, 2), (3, 3), (3, 4)], 3, 4, None, Some(4)),
        (vec![(1, 1)], 1, 2, Some(2), None),
        (vec![(0, 1)], 0, 1, None, Some(1)),
        (vec![(1, 1), (1, 2), (4, 3)], 3, 3, Some(3), None),
    ] {
        let mut c = f.checks(FeedbackPolicy::OpenLoop, Some(OnDifference::Report))?;
        for (t, v) in values {
            c.before_advance(step(t))?;
            for n in 0..2 {
                assert_eq!(c.accept(port(n), step(t), &(v as u32))?, Decision::Continue);
            }
        }
        c.complete_tag(step(4))?;
        let d = c.report().first_difference().unwrap();
        assert_eq!(
            (&d.stream, d.tag, d.occurrence),
            (f.sources[1].point(), step(at), ordinal)
        );
        assert_eq!(d.values::<u32>()?, (expected.as_ref(), actual.as_ref()));
    }
    Ok(())
}

#[test]
fn strict_checks_are_scoped_and_compare_stops_are_independent() -> Result<()> {
    let f = Fixture::new()?;
    for (feedback, compare, strict, comparison) in [
        (FeedbackPolicy::Strict, None, true, false),
        (FeedbackPolicy::Strict, Some(OnDifference::Stop), true, true),
        (
            FeedbackPolicy::Validated,
            Some(OnDifference::Stop),
            false,
            true,
        ),
        (
            FeedbackPolicy::OpenLoop,
            Some(OnDifference::Stop),
            false,
            true,
        ),
        (FeedbackPolicy::OpenLoop, None, false, false),
    ] {
        let mut c = f.checks(feedback, compare)?;
        assert_eq!(
            c.complete_producers(&f.paths[1].target, step(1))?,
            Decision::Continue
        );
        let decision = c.complete_producers(&f.paths[0].target, step(1))?;
        assert_eq!(decision == Decision::Stop, strict || comparison);
        let r = c.report();
        assert_eq!((r.feedback_stop, r.comparison_stop), (strict, comparison));
        assert_eq!(r.last_completed, None);
        assert!(r.difference(&f.sources[1]).is_none());
        if feedback == FeedbackPolicy::OpenLoop {
            assert_eq!(r.validity(&f.paths[0].target, step(1)), Validity::Unchecked);
        }
    }
    let mut c = f.checks(FeedbackPolicy::Strict, None)?;
    for n in 0..2 {
        for v in [1u32, 2] {
            c.accept(port(n), step(1), &v)?;
        }
    }
    c.complete_tag(step(1))?;
    assert_eq!(c.before_advance(step(4))?, Decision::Stop);
    let report = c.report();
    assert_eq!(report.first_difference().unwrap().tag, step(3));
    assert_eq!(report.last_completed, Some(step(1)));
    assert_eq!(
        report.validity(&f.paths[0].target, step(2)),
        Validity::Verified
    );
    assert_eq!(
        report.validity(&f.paths[0].target, step(3)),
        Validity::Unchecked
    );
    Ok(())
}

#[test]
fn delayed_invalidation_survives_later_matches() -> Result<()> {
    let f = Fixture::new()?;
    let mut c = f.checks(FeedbackPolicy::Validated, None)?;
    for n in [1, 0] {
        for v in [if n == 1 { 9u32 } else { 1 }, 2] {
            assert_eq!(c.accept(port(n), step(1), &v)?, Decision::Continue);
        }
    }
    c.complete_tag(step(1))?;
    for n in 0..2 {
        c.accept(port(n), step(3), &3u32)?;
    }
    c.complete_tag(step(3))?;
    let boundary = Tag::new(Duration::from_millis(2), 1);
    c.complete_tag(boundary)?;
    let r = c.report();
    assert_eq!(
        r.validity(&PortId::new("ctrl/unknown")?, step(1)),
        Validity::Unchecked
    );
    assert_eq!(r.validity(&f.paths[0].target, boundary), Validity::Verified);
    assert_eq!(
        r.validity(&f.paths[1].target, Tag::new(Duration::from_millis(2), 0)),
        Validity::Verified
    );
    assert_eq!(
        r.validity(&f.paths[1].target, boundary),
        Validity::Unverified
    );
    assert_eq!(r.difference(&f.sources[1]).unwrap().occurrence, 1);
    assert_eq!(
        r.validity(&f.paths[0].target, Tag::new(Duration::from_secs(2), 0)),
        Validity::Unchecked
    );
    Ok(())
}

#[test]
fn persistent_export_preserves_earlier_uncached_values() -> Result<()> {
    let f = Fixture::new()?;
    let mut c = f.checks(FeedbackPolicy::Validated, None)?;
    let mut recorder = Recording::persistent()
        .capture(&f.sources[0])
        .finish()
        .resolve(&f.owner, None, |_, _| Ok(()))?
        .bind(&[(f.paths[0].source.clone(), port(0))].into())?;
    c.accept(port(0), step(1), &1u32)?;
    recorder.capture_port(port(0), step(1), &1u32)?;
    c.accept_and_capture(port(0), step(1), &9u32, Some(&mut recorder))?;
    c.accept_and_capture(port(0), step(3), &3u32, Some(&mut recorder))?;
    recorder.end(Terminal::Idle, Some(step(3)));
    let bundle = boomerang_replay::RecordingBundle::new(0u32, recorder.seal()?);
    let mut values = vec![];
    bundle.export()?.write(|event| {
        values.push(boomerang_codec::decode::<u32>(event.payload)?);
        Ok(())
    })?;
    assert_eq!(values, [1, 9, 3]);
    Ok(())
}

#[test]
fn typed_stop_retains_its_own_cause_after_canonical_divergence() -> Result<()> {
    #[derive(facet::Facet, Clone, PartialEq)]
    struct Reading {
        value: f32,
    }
    impl boomerang_replay::PersistentPayload for Reading {}
    let mut owner = Streams::default();
    owner.root("ctrl", ("tests.ctrl", 1));
    let path = DependencyPath {
        source: PortId::new("ctrl/out")?,
        target: PortId::new("ctrl/in")?,
        delays: vec![],
    };
    let stream = owner.declare::<Reading>(
        ObservationPoint::Publication(path.source.clone()),
        "reading",
        PayloadCodec::of::<Reading>(),
    )?;
    let ports = [(path.source.clone(), port(0))].into();
    let mut recorder = Recording::persistent()
        .capture(&stream)
        .finish()
        .resolve(&owner, None, |_, _| Ok(()))?
        .bind(&ports)?;
    for i in 1..=2 {
        recorder.capture_port(port(0), step(i), &Reading { value: 0.0 })?;
    }
    recorder.end(Terminal::Idle, Some(step(2)));
    let reference = recorder.seal()?;
    let mut checks = Checks::new(&reference);
    checks.compare(&stream)?;
    let mut c = checks.bind(
        &owner,
        &ports,
        [&path.target],
        std::slice::from_ref(&path),
        FeedbackPolicy::Validated,
        OnDifference::Stop,
    )?;
    assert_eq!(
        c.accept(port(0), step(1), &Reading { value: -0.0 })?,
        Decision::Continue
    );
    c.complete_tag(step(1))?;
    assert_eq!(
        c.accept(port(0), step(2), &Reading { value: 1.0 })?,
        Decision::Stop
    );
    let r = c.report();
    assert!(r.comparison_stop);
    assert_eq!(r.invalidations[&path.target].cause.occurrence, 1);
    let typed = r.difference(&stream).unwrap();
    assert_eq!(typed.occurrence, 2);
    assert_eq!(typed.values::<Reading>()?.1.unwrap().value, 1.0);
    Ok(())
}
