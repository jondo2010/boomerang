//! Replay recorded inputs and optionally save the resulting execution.
use crate::{components::display::History, deployments::replay, scenario::ScenarioConfig};
use anyhow::Result;
use boomerang::{replay::Mcap, runtime::Run, RecordingBundle};
use boomerang_util::runner::Runner;
use std::path::Path;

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

pub fn replay_file(path: &Path, record: Option<&Path>) -> Result<()> {
    let app = crate::application::declare()?;
    let reader = Mcap::open(path)?;
    let (bundle, output) = if let Some(destination) = record {
        match std::fs::symlink_metadata(destination) {
            Ok(_) => anyhow::ensure!(
                !same_file::is_same_file(path, destination)?,
                "replay and record paths identify the same file"
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Err(error) => return Err(error.into()),
        }
        let (bundle, digest) = reader.load_with_digest::<ScenarioConfig>(app.topology())?;
        (bundle, Some((destination, digest)))
    } else {
        (reader.load::<ScenarioConfig>(app.topology())?, None)
    };
    let config = bundle.configuration();
    config.validate()?;
    let reference = bundle.history();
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
    let deployment = replay::select(&app, config, reference)?.record(replay::capture(&app.streams));
    let run = Runner::logical().run_compiled(deployment.compile()?)?;
    display_history(&run);
    let actual = run.into_recording()?;
    actual.complete_boundary()?;
    if let Some((destination, digest)) = output {
        let candidate = capture_bundle(*config, actual).with_parent(digest);
        let directory = destination
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let temporary = tempfile::NamedTempFile::new_in(directory)?.into_temp_path();
        Mcap::write(&temporary, &candidate)?;
        temporary.persist(destination)?;
    }
    Ok(())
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
