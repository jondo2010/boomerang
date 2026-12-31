//! Compare completed tracker executions without starting reactors.
use crate::{application::Streams, FreshnessOverride, Phase, ScenarioConfig, Status};
use anyhow::{ensure, Context, Result};
use boomerang::{prelude::Tag, replay::Mcap, RecordedEvent, RecordingBundle};
use std::{fmt, path::Path, time::Duration};

/// A validated pair of runs with a shared parent digest and identical deliveries.
#[derive(Debug)]
pub struct FreshnessReport {
    /// Trusted run without overrides.
    pub reference: RunSummary,
    /// Run with the requested change.
    pub candidate: RunSummary,
    /// Earliest changed publication through the earlier shutdown.
    pub first_changed_status: Option<StatusDifference>,
}

/// Measurements over one complete execution.
#[derive(Debug)]
pub struct RunSummary {
    /// Effective freshness limit.
    pub freshness_budget: Duration,
    /// Logical time in the published Degraded mode.
    pub degraded_duration: Duration,
    /// Effective graceful shutdown tag.
    pub termination: Tag,
    /// Whether the recording includes request publications.
    pub request_stream_present: bool,
}

/// A difference at one logical tag and occurrence.
#[derive(Debug)]
pub struct StatusDifference {
    /// Logical offset and microstep.
    pub tag: Tag,
    /// One-based position in the status stream.
    pub occurrence: usize,
    /// Reference value at this tag, if present.
    pub expected: Option<Status>,
    /// Candidate value at this tag, if present.
    pub actual: Option<Status>,
}

type Execution = RecordingBundle<ScenarioConfig>;

/// Validate a single budget change and compare two saved tracker runs.
/// Different behavior is a successful report. Invalid evidence returns an error.
pub fn compare_freshness(
    reference: impl AsRef<Path>,
    candidate: impl AsRef<Path>,
    expected_budget: Duration,
) -> Result<FreshnessReport> {
    let app = crate::declare()?;
    let load = |path: &Path| Mcap::open(path)?.load::<ScenarioConfig>(app.topology());
    let reference = load(reference.as_ref()).context("invalid reference recording")?;
    let candidate = load(candidate.as_ref()).context("invalid candidate recording")?;
    analyze(&app.streams, &reference, &candidate, expected_budget)
}

fn analyze(
    streams: &Streams,
    reference: &Execution,
    candidate: &Execution,
    budget: Duration,
) -> Result<FreshnessReport> {
    let parent = reference
        .parent_digest()
        .context("missing reference parent digest")?;
    ensure!(
        candidate
            .parent_digest()
            .context("missing candidate parent digest")?
            == parent,
        "different source digests"
    );
    ensure!(
        reference.override_evidence().is_none(),
        "reference contains an override"
    );
    let mut expected = *reference.configuration();
    expected.validate()?;
    let change = FreshnessOverride::new(expected.freshness_budget, budget)?;
    let recorded = candidate
        .recorded_override::<FreshnessOverride>()?
        .context("missing candidate freshness override")?;
    ensure!(
        recorded == change,
        "unexpected freshness override: expected {change:?}, got {recorded:?}"
    );
    expected.freshness_budget = budget;
    ensure!(
        candidate.configuration() == &expected,
        "incompatible candidate configuration: expected {expected:?}, got {:?}",
        candidate.configuration()
    );

    let left = reference.history();
    let right = candidate.history();
    let a = left
        .requested_boundary()
        .context("incomplete reference execution")?;
    let b = right
        .requested_boundary()
        .context("incomplete candidate execution")?;
    same_inputs(
        "command",
        left.events(&streams.command)?,
        right.events(&streams.command)?,
    )?;
    same_inputs(
        "frame",
        left.events(&streams.frame)?,
        right.events(&streams.frame)?,
    )?;
    let expected = left
        .events(&streams.status)
        .context("missing reference status stream")?;
    let actual = right
        .events(&streams.status)
        .context("missing candidate status stream")?;
    Ok(FreshnessReport {
        reference: summarize(streams, reference, a)?,
        candidate: summarize(streams, candidate, b)?,
        first_changed_status: first_change(expected, actual, a.min(b)),
    })
}

fn summarize(streams: &Streams, execution: &Execution, termination: Tag) -> Result<RunSummary> {
    let config = execution.configuration();
    let history = execution.history();
    let degraded_duration = history
        .intervals(&streams.status)?
        .filter(|i| i.value.map_or(config.initial_mode, |s| s.mode) == Phase::Degraded)
        .map(|i| i.duration())
        .sum();
    Ok(RunSummary {
        freshness_budget: config.freshness_budget,
        degraded_duration,
        termination,
        request_stream_present: history.contains(&streams.request)?,
    })
}

fn same_inputs<T: PartialEq>(
    name: &str,
    left: &[RecordedEvent<T>],
    right: &[RecordedEvent<T>],
) -> Result<()> {
    ensure!(left == right, "different {name} deliveries");
    Ok(())
}

fn first_change(
    expected: &[RecordedEvent<Status>],
    actual: &[RecordedEvent<Status>],
    boundary: Tag,
) -> Option<StatusDifference> {
    for i in 0..expected.len().max(actual.len()) {
        let (left, right) = (expected.get(i), actual.get(i));
        let tag = left.into_iter().chain(right).map(|event| event.tag).min()?;
        if tag > boundary {
            break;
        }
        if left != right {
            let at_tag =
                |event: &RecordedEvent<Status>| (event.tag == tag).then(|| event.value.clone());
            return Some(StatusDifference {
                tag,
                occurrence: i + 1,
                expected: left.and_then(at_tag),
                actual: right.and_then(at_tag),
            });
        }
    }
    None
}

impl fmt::Display for FreshnessReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "Matching source digests and identical command and frame deliveries"
        )?;
        for (label, run) in [
            ("Reference", &self.reference),
            ("Candidate", &self.candidate),
        ] {
            writeln!(
                f,
                "{label} budget {:?}, time in Degraded {:?}, shutdown {}",
                run.freshness_budget, run.degraded_duration, run.termination
            )?;
            if !run.request_stream_present {
                writeln!(f, "{label} request stream unavailable")?;
            }
        }
        let Some(change) = &self.first_changed_status else {
            return write!(f, "Identical statuses through the earlier shutdown");
        };
        writeln!(
            f,
            "First changed status at {}, occurrence {}",
            change.tag, change.occurrence
        )?;
        for (label, value) in [("Expected", &change.expected), ("Actual", &change.actual)] {
            match value {
                Some(status) => writeln!(f, "{label} {status:?}")?,
                None => writeln!(f, "{label} absent")?,
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{deployments::scripted, Frame, Phase};
    use boomerang::Recording;
    use boomerang_util::runner::Runner;

    #[test]
    fn status_difference_respects_shared_lifetime() {
        let tag = Tag::new(Duration::from_millis(10), 1);
        let later = Tag::new(tag.offset(), 2);
        let event = RecordedEvent {
            tag,
            value: Status {
                observation: None,
                fresh_age: None,
                mode: Phase::Degraded,
                visible: false,
                busy: true,
                skipped: 0,
                submitted: 1,
            },
        };
        let reference = [event.clone(), event.clone()];
        let candidate = [
            event.clone(),
            RecordedEvent {
                tag: later,
                ..event
            },
        ];
        let difference = first_change(&reference, &candidate, later).unwrap();
        assert_eq!(difference.tag, tag);
        assert_eq!(difference.occurrence, 2);
        assert_eq!(difference.expected.as_ref(), Some(&reference[1].value));
        assert!(difference.actual.is_none());
        assert!(first_change(&reference[..1], &candidate, tag).is_none());
    }

    #[test]
    fn freshness_requires_matching_evidence() -> Result<()> {
        let app = crate::declare()?;
        let streams = &app.streams;
        let base = ScenarioConfig::scripted();
        let budget = Duration::from_millis(200);
        let change = FreshnessOverride::new(base.freshness_budget, budget)?;
        let settings = ScenarioConfig {
            freshness_budget: budget,
            ..base
        };
        let capture = |status: bool| -> Result<_> {
            let mut capture = Recording::in_memory()
                .capture(&streams.frame)
                .capture(&streams.command);
            if status {
                capture = capture.capture(&streams.status);
            }
            let compiled = scripted::select(&app, &base)?.record(capture).compile()?;
            Runner::logical().run_compiled(compiled)?.into_recording()
        };
        let reference = RecordingBundle::new(base, capture(true)?).with_parent([1; 32]);
        let candidate = |config| -> Result<_> {
            RecordingBundle::new(config, capture(true)?)
                .with_parent([1; 32])
                .with_override(&change)
        };
        let check =
            |actual: &RecordingBundle<ScenarioConfig>| analyze(streams, &reference, actual, budget);
        let valid = candidate(settings)?;
        let report = check(&valid)?;
        assert!(report.first_changed_status.is_none());
        assert!(!report.candidate.request_stream_present);
        // The short run agrees with every delivery up to its own shutdown.
        // The full run has extra commands and frames beyond that boundary.
        let short = scripted::select_until(&app, &base, Some(1_000_000_000))?
            .record(crate::deployments::replay::capture(streams))
            .compile()?;
        let short = RecordingBundle::new(
            base,
            Runner::logical().run_compiled(short)?.into_recording()?,
        )
        .with_parent([1; 32]);
        let end = short.history().requested_boundary()?;
        let commands = valid.history().events(&streams.command)?;
        let shared = commands.partition_point(|e| e.tag <= end);
        assert!(shared < commands.len());
        assert_eq!(
            short.history().events(&streams.command)?,
            &commands[..shared]
        );
        let error = analyze(streams, &short, &valid, budget).unwrap_err();
        assert!(
            error.to_string().contains("different command deliveries"),
            "{error}"
        );
        assert!(check(&valid.with_parent([2; 32])).is_err());
        assert!(
            check(&RecordingBundle::new(settings, capture(true)?).with_override(&change)?).is_err()
        );
        let unmarked = RecordingBundle::new(settings, capture(true)?).with_parent([1; 32]);
        assert!(check(&unmarked).is_err());
        assert!(check(&unmarked.with_override(&FreshnessOverride {
            original: Duration::ZERO,
            ..change
        })?)
        .is_err());
        assert!(check(&candidate(ScenarioConfig {
            simulated_delay: Duration::ZERO,
            ..settings
        })?)
        .is_err());
        assert!(check(
            &RecordingBundle::new(settings, capture(false)?)
                .with_parent([1; 32])
                .with_override(&change)?
        )
        .is_err());
        let valid = candidate(settings)?;
        let marked = reference.with_override(&change)?;
        assert!(analyze(streams, &marked, &valid, budget).is_err());
        Ok(())
    }

    #[test]
    fn input_equality_includes_pixels() {
        let frame = Frame {
            id: 1,
            captured: Duration::ZERO,
            image: crate::scene(false).into(),
        };
        let original = RecordedEvent {
            tag: Tag::ZERO,
            value: frame.clone(),
        };
        let changed = RecordedEvent {
            tag: Tag::ZERO,
            value: Frame {
                image: crate::scene(true).into(),
                ..frame
            },
        };
        assert!(same_inputs("frame", &[original], &[changed]).is_err());
    }
}
