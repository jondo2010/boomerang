//! Replay recorded inputs and optionally save the resulting execution.
use crate::{
    application::Application, components::display::History, deployments::replay, FreshnessOverride,
    ScenarioConfig,
};
use anyhow::Result;
use boomerang::{replay::Mcap, runtime::Run, RecordingBundle};
use boomerang_util::runner::Runner;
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
        self.execute().map(drop)
    }

    fn execute(self) -> Result<RecordingBundle<ScenarioConfig>> {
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
        let deployment =
            replay::select(&app, &config, reference)?.record(replay::capture(&app.streams));
        let run = Runner::logical().run_compiled(deployment.compile()?)?;
        display_history(&run);
        let actual = run.into_recording()?;
        actual.complete_boundary()?;

        let result = capture_bundle(config, actual).with_parent(digest);
        match change {
            Some(change) => result.with_override(&change),
            None => Ok(result),
        }
    }

    /// Save a completed execution atomically. Reject aliases of the replay source.
    pub fn record(self, destination: impl AsRef<Path>) -> Result<()> {
        let destination = destination.as_ref();
        match std::fs::symlink_metadata(destination) {
            Ok(_) => anyhow::ensure!(
                !same_file::is_same_file(&self.path, destination)?,
                "replay and record paths identify the same file"
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Err(error) => return Err(error.into()),
        }
        let candidate = self.execute()?;
        let directory = destination
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let temporary = tempfile::NamedTempFile::new_in(directory)?.into_temp_path();
        Mcap::write(&temporary, &candidate)?;
        temporary.persist(destination)?;
        Ok(())
    }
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
