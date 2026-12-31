use boomerang::{prelude::Tag, replay::Mcap, Recording, RecordingBundle};
use std::{path::Path, process::Command, time::Duration};
use vision_tracker::{declare, Phase, ScenarioConfig};

fn tracker_in(directory: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_vision-tracker"));
    cmd.current_dir(directory).env_remove("BOOM_REACTION_GRAPH");
    cmd
}

fn ms(offset: u64) -> Tag {
    Tag::new(Duration::from_millis(offset), 0)
}

#[test]
fn replay_generated_inputs_in_an_independent_process() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("scenario.mcap");
    let tracker = || tracker_in(temp.path());
    let generated = Command::new(env!("CARGO_BIN_EXE_vision-tracker-scenario"))
        .arg("--output")
        .arg(&path)
        .output()?;
    assert!(generated.status.success(), "{generated:?}");
    let original = std::fs::read(&path)?;
    let alias = temp.path().join("alias.mcap");
    std::fs::hard_link(&path, &alias)?;
    for destination in [&path, &alias] {
        let rejected = tracker()
            .arg("--replay")
            .arg(&path)
            .arg("--record")
            .arg(destination)
            .output()?;
        assert!(!rejected.status.success());
        assert_eq!(std::fs::read(destination)?, original);
        assert_eq!(std::fs::read(&path)?, original);
    }
    let candidate = "candidate.mcap";
    std::fs::write(temp.path().join(candidate), b"old")?;
    let saved = tracker()
        .arg("--replay")
        .arg(&path)
        .args(["--record", candidate])
        .output()?;
    assert!(saved.status.success(), "{saved:?}");

    let app = declare()?;
    let bundle = Mcap::open(temp.path().join(candidate))?.load::<ScenarioConfig>(app.topology())?;
    assert_eq!(
        bundle.parent_digest(),
        Some(*blake3::hash(&original).as_bytes())
    );
    let history = bundle.history();
    let commands = history.events(&app.streams.command)?;
    let statuses = history.events(&app.streams.status)?;
    assert_eq!(commands.len(), 5);
    assert_eq!(history.events(&app.streams.frame)?.len(), 111);
    assert_eq!(history.events(&app.streams.request)?.len(), 63);
    assert_eq!(statuses.len(), 371);
    let mut updates = statuses.iter();
    let degraded = updates
        .find(|e| e.value.mode == Phase::Degraded && e.value.busy)
        .unwrap();
    assert_eq!((degraded.tag, degraded.value.submitted), (ms(840), 23));
    // The watchdog repeats the previous observation until a new reply arrives.
    let fresh = updates.find_map(|e| {
        let result = e.value.observation.as_ref()?;
        (!result.stale && result.frame.id > degraded.value.submitted)
            .then_some((e.tag, result.frame.id))
    });
    assert_eq!(fresh, Some((ms(1250), 38)));
    let tracking = updates.find(|e| e.value.mode == Phase::Tracking).unwrap();
    assert_eq!(tracking.tag, ms(1650));
    let quit = commands.last().unwrap();
    assert_eq!(
        (quit.tag, quit.value),
        (ms(3700), vision_tracker::Command::Quit)
    );
    assert_eq!(
        history.requested_boundary()?,
        Tag::new(Duration::from_millis(3700), 1)
    );

    std::fs::rename(&path, temp.path().join("moved.mcap"))?;
    let playback = tracker().arg("--replay").arg(candidate).output()?;
    assert!(playback.status.success(), "{playback:?}");
    assert!(String::from_utf8(playback.stderr)?.contains("Degraded"));
    let graph = tracker()
        .env("BOOM_REACTION_GRAPH", "true")
        .arg("--replay")
        .arg(candidate)
        .output()?;
    assert!(!graph.status.success());
    assert!(String::from_utf8(graph.stderr)?.contains("requires execution"));
    Ok(())
}

#[test]
fn missing_quit_reaches_the_guard_without_replacing_the_destination() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("silent.mcap");
    let destination = temp.path().join("candidate.mcap");
    let app = declare()?;
    let scenario = Recording::persistent()
        .capture(&app.streams.command)
        .capture(&app.streams.frame)
        .scenario(app.topology())?
        .finish(ms(100))?;
    Mcap::write(
        &path,
        &RecordingBundle::new(ScenarioConfig::scripted(), scenario),
    )?;
    std::fs::write(&destination, b"old")?;
    let guarded = tracker_in(temp.path())
        .arg("--replay")
        .arg(&path)
        .arg("--record")
        .arg(&destination)
        .output()?;
    assert!(!guarded.status.success());
    let error = String::from_utf8(guarded.stderr)?;
    assert!(error.contains("verification limit reached"), "{error}");
    assert_eq!(std::fs::read(&destination)?, b"old");
    Ok(())
}
