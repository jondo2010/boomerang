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
    let reference = "reference.mcap";
    std::fs::write(temp.path().join(reference), b"old")?;
    let saved = tracker()
        .arg("--replay")
        .arg(&path)
        .args(["--record", reference])
        .output()?;
    assert!(saved.status.success(), "{saved:?}");

    let app = declare()?;
    let bundle = Mcap::open(temp.path().join(reference))?.load::<ScenarioConfig>(app.topology())?;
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

    let reference_path = temp.path().join(reference);
    let before = std::fs::read(&reference_path)?;
    let candidate = temp.path().join("candidate.mcap");
    let experiment = tracker()
        .arg("--replay")
        .arg(&path)
        .args(["--freshness-budget-ms", "200", "--record"])
        .arg(&candidate)
        .output()?;
    assert!(experiment.status.success(), "{experiment:?}");
    assert_eq!(std::fs::read(&path)?, original);
    assert_eq!(std::fs::read(&reference_path)?, before);
    let changed = Mcap::open(&candidate)?.load::<ScenarioConfig>(app.topology())?;
    let actual = changed.history();
    assert_eq!(changed.parent_digest(), bundle.parent_digest());
    assert_eq!(actual.events(&app.streams.command)?, commands);
    assert_eq!(
        actual.events(&app.streams.frame)?,
        history.events(&app.streams.frame)?
    );
    let updates = actual.events(&app.streams.status)?;
    assert_eq!(
        updates
            .iter()
            .find(|e| e.tag == ms(840))
            .unwrap()
            .value
            .mode,
        Phase::Tracking
    );
    let requests = actual.events(&app.streams.request)?;
    assert_ne!(requests, history.events(&app.streams.request)?);
    for observation in updates.iter().filter_map(|e| e.value.observation.as_ref()) {
        let request = requests
            .iter()
            .find(|r| r.value.id == observation.frame.id)
            .unwrap();
        let delay = if (ms(750)..ms(1150)).contains(&request.tag) {
            changed.configuration().simulated_delay
        } else {
            Duration::ZERO
        };
        assert_eq!(
            observation.frame.captured + observation.latency,
            request.tag.offset() + delay
        );
    }

    check_isolation(temp.path(), &path, reference)?;
    std::fs::rename(&path, temp.path().join("moved.mcap"))?;
    let compare = |budget: &str| {
        Command::new(env!("CARGO_BIN_EXE_vision-tracker-compare"))
            .arg(&reference_path)
            .arg(&candidate)
            .args(["--expect-freshness-budget-ms", budget])
            .output()
    };
    let wrong = compare("300")?;
    assert_eq!(wrong.status.code(), Some(2));
    assert!(String::from_utf8(wrong.stderr)?.contains("unexpected freshness override"));
    let result = compare("200")?;
    assert!(result.status.success(), "{result:?}");
    let text = String::from_utf8(result.stdout)?;
    let (index, (expected, observed)) = statuses
        .iter()
        .zip(updates)
        .enumerate()
        .find(|(_, (a, b))| a != b)
        .unwrap();
    assert_eq!(expected.tag, observed.tag);
    assert!(
        text.contains(&format!("at {}, occurrence {}", expected.tag, index + 1)),
        "{text}"
    );
    assert!(text.contains(&format!("Expected {:?}", expected.value)));
    assert!(text.contains(&format!("Actual {:?}", observed.value)));

    // Cross-check the interval sum using only transitions into and out of Degraded.
    for (label, run) in [("Reference", history), ("Candidate", actual)] {
        let mut entered = None;
        let mut elapsed = Duration::ZERO;
        for event in run.events(&app.streams.status)? {
            if event.value.mode == Phase::Degraded {
                entered.get_or_insert(event.tag.offset());
            } else if let Some(start) = entered.take() {
                elapsed += event.tag.offset() - start;
            }
        }
        if let Some(start) = entered {
            elapsed += run.requested_boundary()?.offset() - start;
        }
        assert!(
            text.lines().any(|line| line.starts_with(label)
                && line.contains(&format!("time in Degraded {elapsed:?}"))),
            "{text}"
        );
    }
    let playback = tracker().arg("--replay").arg(reference).output()?;
    assert!(playback.status.success(), "{playback:?}");
    assert!(String::from_utf8(playback.stderr)?.contains("Degraded"));
    let graph = tracker()
        .env("BOOM_REACTION_GRAPH", "true")
        .arg("--replay")
        .arg(reference)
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
        .arg("--trace=boomerang::replay=info")
        .arg("--replay")
        .arg(&path)
        .arg("--record")
        .arg(&destination)
        .output()?;
    assert!(!guarded.status.success());
    let error = String::from_utf8(guarded.stderr)?;
    assert!(error.contains("verification limit reached"), "{error}");
    for endpoint in ["vision/command", "vision/frame"] {
        assert!(
            error.lines().any(|line| line.contains(endpoint)
                && line.contains("count=0")
                && !line.contains("first=")
                && !line.contains("last=")),
            "{error}"
        );
    }
    assert_eq!(std::fs::read(&destination)?, b"old");
    Ok(())
}

fn check_isolation(dir: &Path, scenario: &Path, control: &str) -> anyhow::Result<()> {
    let saved = tracker_in(dir)
        .arg("--replay")
        .arg(scenario)
        .args(["--record", "boundary.mcap", "--capture-boundary", "tracker"])
        .output()?;
    assert!(saved.status.success(), "{saved:?}");
    let isolated = |args: &[&str]| {
        tracker_in(dir)
            .args(["--replay", "boundary.mcap", "--profile", "tracker"])
            .args(args)
            .output()
    };
    let same = isolated(&["--record", "isolated.mcap"])?;
    assert!(same.status.success(), "{same:?}");
    let app = declare()?;
    let load = |name| Mcap::open(dir.join(name))?.load::<ScenarioConfig>(app.topology());
    let reference = load("boundary.mcap")?;
    let repeated = load("isolated.mcap")?;
    assert_eq!(
        repeated.history().requested_boundary()?,
        Tag::new(Duration::from_millis(3700), 1)
    );
    let streams = &app.streams;
    let reply = &reference.history().events(&streams.reply)?[10];
    assert_eq!(
        (reply.tag, reply.value.id),
        (Tag::new(Duration::from_millis(1240), 1), 38)
    );
    load(control)?
        .history()
        .compare(reference.history())
        .stream(&streams.command)?
        .stream(&streams.frame)?
        .stream(&streams.request)?
        .stream(&streams.status)?
        .termination()
        .verify()?;
    reference
        .history()
        .compare(repeated.history())
        .stream(&streams.command)?
        .stream(&streams.frame)?
        .stream(&streams.reply)?
        .stream(&streams.settings)?
        .stream(&streams.request)?
        .stream(&streams.status)?
        .termination()
        .verify()?;

    for policy in [None, Some("validated"), Some("open-loop")] {
        let mut args = vec!["--freshness-budget-ms", "200"];
        if let Some(policy) = policy {
            args.extend(["--feedback", policy]);
        }
        let result = isolated(&args)?;
        let text = String::from_utf8(result.stderr)?;
        assert!(
            text.contains(&format!("status #82 at {}", ms(810))),
            "{text}"
        );
        assert!(
            text.contains("Visibility expected false, actual true"),
            "{text}"
        );
        if policy == Some("open-loop") {
            assert!(text.contains("OpenLoop replay failed"), "{text}");
            assert!(!text.contains("vision/reply unverified"), "{text}");
            assert!(!text.contains("request #11"), "{text}");
        } else {
            assert!(
                text.contains(&format!("vision/reply unverified from {}", ms(1240))),
                "{text}"
            );
            assert!(
                text.contains(&format!(
                    "request #11 at {} expected frame 38, actual absent",
                    ms(1240)
                )),
                "{text}"
            );
        }
        if policy.is_none() {
            assert!(result.status.success(), "{text}");
            assert!(
                text.contains(&format!(
                    "Strict replay stopped by verification. Last completed tag {}",
                    ms(1240)
                )) && text.contains("Scheduler terminal Aborted"),
                "{text}"
            );
        } else {
            assert!(!result.status.success(), "{text}");
            assert!(text.contains("unexpected inference reply"), "{text}");
        }
    }
    Ok(())
}
