//! Replay recorded inputs and optionally save the resulting execution.
use crate::{
    application::Application, components::display::History, deployments::replay, FreshnessOverride,
    ScenarioConfig,
};
use anyhow::Result;
use boomerang::{replay::Mcap, runtime::Run, RecordingBundle};
use boomerang_util::runner::{Runner, RunnerCli};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

fn display_history(run: &Run) {
    if let Some(history) = run.state::<History>("display") {
        for update in &history.0 {
            update.print();
        }
    }
}

fn capture_bundle(
    config: ScenarioConfig,
    history: boomerang::Recording,
) -> RecordingBundle<ScenarioConfig> {
    RecordingBundle::new(config, history).with_source(
        crate::application::TOPOLOGY,
        option_env!("VISION_TRACKER_REVISION").map(str::to_owned),
    )
}

/// A validated source and settings for a fresh logical execution.
pub struct Replay {
    app: Application,
    path: PathBuf,
    bundle: RecordingBundle<ScenarioConfig>,
    digest: [u8; 32],
    change: Option<FreshnessOverride>,
}

impl Replay {
    /// Restore a scenario or execution without starting its reactors.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = std::path::absolute(path)?;
        let app = crate::application::declare()?;
        let (bundle, digest) =
            Mcap::open(&path)?.load_with_digest::<ScenarioConfig>(app.topology())?;
        let config = bundle.configuration();
        config.validate()?;
        let reference = bundle.history();
        reference.events(&app.streams.command)?;
        validate_frames(
            reference
                .events(&app.streams.frame)?
                .iter()
                .map(|event| (event.value.id, event.value.captured)),
        )?;
        if reference.scenario_horizon().is_none() {
            for (name, present) in [
                ("request", reference.contains(&app.streams.request)?),
                ("status", reference.contains(&app.streams.status)?),
            ] {
                if !present {
                    eprintln!("warning: execution recording lacks the {name} reference stream");
                }
            }
        }

        Ok(Self {
            app,
            path,
            bundle,
            digest,
            change: None,
        })
    }

    /// Replace the restored budget once. The new value must be positive and different.
    pub fn with_freshness_budget(mut self, budget: Duration) -> Result<Self> {
        anyhow::ensure!(self.change.is_none(), "duplicate freshness override");
        self.change = Some(FreshnessOverride::new(
            self.bundle.configuration().freshness_budget,
            budget,
        )?);
        Ok(self)
    }

    /// Execute without saving a file.
    pub fn run(self) -> Result<()> {
        self.execute(replay::Mode::Ordinary, None, None)
    }

    /// Save a completed execution atomically. Reject aliases of the replay source.
    pub fn record(self, destination: impl AsRef<Path>) -> Result<()> {
        self.execute(replay::Mode::Ordinary, None, Some(destination.as_ref()))
    }

    pub(crate) fn execute(
        self,
        mode: replay::Mode,
        cli: Option<RunnerCli>,
        destination: Option<&Path>,
    ) -> Result<()> {
        if let Some(destination) = destination {
            check_destination(&self.path, destination)?;
        }
        let Self {
            app,
            bundle,
            digest,
            change,
            ..
        } = self;
        let mut config = *bundle.configuration();
        if let Some(change) = change {
            config.freshness_budget = change.replacement;
        }
        let reference = bundle.history();
        let compiled = replay::compile(&app, &config, reference, mode, destination.is_some())?;
        let execute = |runner: Runner, compiled| {
            let run = runner
                .with_logical_pacing()
                .run_compiled(compiled)
                .inspect_err(|error| {
                    if let Some(report) = error.downcast_ref::<boomerang::ReplayReport>() {
                        print_report(report, &app.streams);
                    }
                })?;
            display_history(&run);
            if let Some(report) = run.replay_report() {
                print_report(report, &app.streams);
                eprintln!("Scheduler terminal {:?}", run.terminal);
                if destination.is_none() {
                    return Ok(());
                }
            }
            let actual = run.into_recording()?;
            actual.complete_boundary()?;
            if let Some(destination) = destination {
                let mut candidate = capture_bundle(config, actual).with_parent(digest);
                if let Some(change) = change {
                    candidate = candidate.with_override(&change)?;
                }
                save(destination, &candidate)?;
            }
            Ok(())
        };
        match cli {
            Some(cli) => cli.dispatch_compiled(compiled, execute),
            None => execute(Runner::logical(), compiled),
        }
    }
}

fn check_destination(source: &Path, destination: &Path) -> Result<()> {
    match std::fs::symlink_metadata(destination) {
        Ok(_) => anyhow::ensure!(
            !same_file::is_same_file(source, destination)?,
            "replay and record paths identify the same file"
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

fn save(destination: &Path, candidate: &RecordingBundle<ScenarioConfig>) -> Result<()> {
    let directory = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let temporary = tempfile::NamedTempFile::new_in(directory)?.into_temp_path();
    Mcap::write(&temporary, candidate)?;
    temporary.persist(destination)?;
    tracing::info!(target: "boomerang::replay", path = %destination.display(), "Published recording");
    Ok(())
}

fn print_report(report: &boomerang::ReplayReport, streams: &crate::application::Streams) {
    use boomerang::ReplayStop;
    if let Some(diff) = report.difference(&streams.status) {
        eprintln!("status #{} at {}", diff.occurrence, diff.tag);
        if let Ok((Some(expected), Some(actual))) = diff.values::<crate::Status>() {
            eprintln!(
                "Visibility expected {}, actual {}",
                expected.visible, actual.visible
            );
        }
    }
    if let Some(diff) = report.difference(&streams.request) {
        if let Ok((expected, actual)) = diff.values::<crate::Frame>() {
            let frame = |value: Option<&crate::Frame>| {
                value.map_or_else(|| "absent".into(), |f| format!("frame {}", f.id))
            };
            eprintln!(
                "request #{} at {} expected {}, actual {}",
                diff.occurrence,
                diff.tag,
                frame(expected),
                frame(actual)
            );
        }
    }
    if let Some(diff) = report.difference(&streams.settings) {
        eprintln!("settings #{} at {}", diff.occurrence, diff.tag);
    }
    for (input, invalid) in &report.invalidations {
        eprintln!(
            "{input} unverified from {} due to {}",
            invalid.from, invalid.cause.stream
        );
    }
    let reason = match report.stop {
        Some(ReplayStop::Verification) => "stopped by verification",
        Some(ReplayStop::Shutdown) => "completed with application shutdown",
        Some(ReplayStop::Failure) => "failed",
        Some(ReplayStop::Horizon) => "reached the reference horizon",
        Some(ReplayStop::Limit) => "reached the execution limit",
        _ => "incomplete",
    };
    eprintln!(
        "{:?} replay {reason}. Last completed tag {}",
        report.policy,
        report
            .last_completed
            .map_or_else(|| "none".into(), |tag| tag.to_string())
    );
}

/// Check the tracker arithmetic preconditions before deployment.
fn validate_frames(frames: impl Iterator<Item = (u64, std::time::Duration)>) -> Result<()> {
    let mut previous = (0, std::time::Duration::ZERO);
    for (id, captured) in frames {
        anyhow::ensure!(
            id > previous.0,
            "expected frame ID above {}, got {id}",
            previous.0
        );
        anyhow::ensure!(
            captured >= previous.1,
            "capture time regressed at frame {id}"
        );
        previous = (id, captured);
    }
    Ok(())
}

#[test]
fn replay_frame_order() {
    for (samples, valid) in [
        ([(1, 2), (3, 2)], true),
        ([(0, 1), (2, 2)], false),
        ([(2, 1), (2, 2)], false),
        ([(2, 1), (1, 2)], false),
        ([(1, 2), (2, 1)], false),
    ] {
        let frames = samples
            .into_iter()
            .map(|(id, ms)| (id, std::time::Duration::from_millis(ms)));
        assert_eq!(validate_frames(frames).is_ok(), valid, "{samples:?}");
    }
}
