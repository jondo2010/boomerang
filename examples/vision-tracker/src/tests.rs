use crate::{
    application,
    components::{
        camera::{Camera, ReadFrame},
        display::History,
        inference,
    },
    deployments::{
        live::{self, Devices},
        replay, scripted,
    },
    interfaces::CommandPorts,
    messages::{Command, Detection, Image, ObjectClass, Reply},
    policy::Phase::*,
    worker::{Device, OpenDevice},
    TrackerOptions,
};
use anyhow::Result;
use boomerang::prelude::*;
use boomerang_util::runner::Runner;
use clap::Parser;
use std::{
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

#[test]
fn tracker_cli_limits_recording_to_replay() -> Result<()> {
    for args in [
        &["--synthetic", "--fast-forward"][..],
        &["--replay", "file"],
        &["--replay", "file", "--fast-forward", "--record", "out"],
    ] {
        TrackerOptions::try_parse_from(["tracker"].into_iter().chain(args.iter().copied()))?;
    }
    for args in [
        &["--scripted"][..],
        &["--replay", "file", "--check-replay"],
        &["--record", "file"],
        &["--freshness-budget-ms", "200"],
        &["--replay", "file", "--freshness-budget-ms", "0"],
        &[
            "--replay",
            "file",
            "--freshness-budget-ms",
            "200",
            "--freshness-budget-ms",
            "300",
        ],
        &["--synthetic", "--fast-forward", "--record", "file"],
    ] {
        assert!(
            TrackerOptions::try_parse_from(["tracker"].into_iter().chain(args.iter().copied()))
                .is_err(),
            "{args:?}"
        );
    }
    for args in [
        &["--synthetic"][..],
        &["--delay-ms", "10"],
        &["--cpu"],
        &["--timeout", "1s"],
        &["--reaction-graph"],
    ] {
        assert!(TrackerOptions::try_parse_from(
            ["tracker", "--replay", "file"]
                .into_iter()
                .chain(args.iter().copied())
        )
        .is_err());
    }
    Ok(())
}

#[test]
fn script_degrades_before_reply_then_recovers_and_confirms_absence() -> Result<()> {
    let app = application::declare()?;
    let compiled = scripted::select(&app, &crate::scenario::ScenarioConfig::scripted())?
        .record(replay::capture(&app.streams))
        .compile()?;
    let run = Runner::logical().run_compiled(compiled)?;
    let events = &run.state::<History>("display").unwrap().0;
    let mut modes: Vec<_> = events.iter().map(|event| event.status.mode).collect();
    modes.dedup();
    assert_eq!(modes, [Idle, Tracking, Degraded, Tracking, Idle]);
    let timeout = events
        .iter()
        .find(|event| event.status.mode == Degraded)
        .unwrap();
    assert!(timeout.status.busy);
    assert!(!timeout.status.visible);
    let held = events
        .iter()
        .find(|event| event.status.mode == Degraded && event.at >= Duration::from_millis(1150))
        .unwrap();
    assert!(held.status.busy);
    assert_eq!(held.status.submitted, timeout.status.submitted);
    let recovered = events
        .iter()
        .find(|event| event.at > held.at && event.status.visible)
        .unwrap();
    let observation = recovered.status.observation.as_ref().unwrap();
    assert!(observation
        .detections
        .iter()
        .any(|d| d.class == ObjectClass::Person));
    // Frame 1 arrives at zero. The script resumes between two camera ticks.
    let latest = recovered.at.as_nanos() / crate::synthetic::FRAME_PERIOD.as_nanos() + 1;
    assert_eq!(u128::from(recovered.status.submitted), latest);
    let trace = run.into_recording()?;
    // Replay the real camera and Script deliveries in memory before any serialization.
    let streams = &app.streams;
    let deployment = replay::select(&app, &crate::ScenarioConfig::scripted(), &trace)?
        .record(replay::capture(streams));
    let actual = Runner::logical()
        .run_compiled(deployment.compile()?)?
        .into_recording()?;
    trace
        .compare(&actual)
        .stream(&streams.command)?
        .stream(&streams.frame)?
        .stream(&streams.request)?
        .stream(&streams.status)?
        .termination()
        .verify()?;
    Ok(())
}

#[test]
fn disconnected_worker_fails_the_run() -> Result<()> {
    let app = application::declare()?;
    let graph = live::select(
        &app,
        Devices {
            delay_ms: Some(150),
            camera: Box::new(|| {
                let (stop, stopped) = mpsc::channel::<()>();
                Ok(Device {
                    operation: Box::new(move || {
                        match stopped.recv_timeout(Duration::from_millis(20)) {
                            Err(mpsc::RecvTimeoutError::Timeout) => {
                                Ok((Instant::now(), crate::synthetic::scene(false)))
                            }
                            _ => anyhow::bail!("read interrupted"),
                        }
                    }),
                    stop: Box::new(move || drop(stop)),
                })
            }),
            start: Instant::now(),
            viewer: Box::new(|| {
                Ok(Device {
                    operation: Box::new(|_| Ok(())),
                    stop: Box::new(|| {}),
                })
            }),
            detector: Box::new(|worker, reply, _| {
                let (frame, delay) = worker.recv_timeout(Duration::from_secs(2)).unwrap();
                assert_eq!(delay, Duration::from_millis(150));
                // The first transfer succeeded. Only the next transfer can report failure.
                drop(worker);
                reply
                    .send(Reply {
                        id: frame.id,
                        detections: Ok(Vec::new()),
                    })
                    .unwrap();
            }),
        },
    )?
    .compile()?;
    let run = Runner::default()
        .with_timeout(Duration::from_secs(3))
        .run_compiled(graph);
    assert_eq!(run.err().unwrap().to_string(), "effect outcome failed");
    Ok(())
}

// The test sends Quit only after observing the stale image.
#[derive(Reactor)]
#[reactor(interface = CommandPorts, resources = TestKeys, config = mpsc::Sender<PhysicalSender<Command>>)]
struct TestCommands;

#[derive(Default, Resources)]
struct TestKeys {
    key: Physical<Command>,
}

#[reactions]
impl TestCommands {
    #[init]
    fn new(
        sender: mpsc::Sender<PhysicalSender<Command>>,
        #[sender(key)] keys: PhysicalSender<Command>,
    ) -> Self {
        sender.send(keys).unwrap();
        Self
    }

    #[reaction]
    fn forward(&self, #[trigger(key)] key: &Command, mut command: Out<Command>) -> ReactionResult {
        command.set(*key)
    }
}

#[test]
fn expired_camera_reply_keeps_its_image_and_discards_its_boxes() -> Result<()> {
    let (output, updates) = mpsc::channel();
    let (stop, stopped) = mpsc::channel();
    let (released, release) = mpsc::channel();
    let start = Instant::now() - Duration::from_secs(1);
    let app = application::declare()?;
    let devices = Devices {
        delay_ms: None,
        camera: Box::new(move || {
            let mut image = Some(Image {
                width: 1,
                height: 1,
                rgb: vec![1, 2, 3],
            });
            Ok(Device {
                operation: Box::new(move || {
                    if let Some(image) = image.take() {
                        return Ok((start, image));
                    }
                    stopped.recv_timeout(Duration::from_secs(5))?;
                    released.send(())?;
                    anyhow::bail!("read interrupted")
                }),
                stop: Box::new(move || {
                    let _ = stop.send(());
                }),
            })
        }),
        start,
        detector: inference::worker(|_| {
            Ok(vec![Detection {
                class: ObjectClass::Person,
                confidence: 0.9,
                min: [0.; 2],
                size: [1.; 2],
            }])
        }),
        viewer: Box::new(move || {
            Ok(Device {
                operation: Box::new(move |update| {
                    let _ = output.send(update);
                    Ok(())
                }),
                stop: Box::new(|| {}),
            })
        }),
    };
    let (sender, input) = mpsc::channel();
    let graph = devices
        .bind(&app)?
        .bind::<TestCommands>(&app.commands, sender)?
        .compile()?;
    let script = thread::spawn(move || {
        let limit = Duration::from_secs(2);
        let quit = input.recv_timeout(limit).unwrap();
        loop {
            let status = updates.recv_timeout(limit).unwrap().status;
            if let Some(obs) = status.observation {
                assert_eq!(status.mode, Degraded);
                assert!(!status.busy && !status.visible);
                assert!(obs.stale && obs.detections.is_empty());
                assert_eq!(obs.frame.image.rgb, [1, 2, 3]);
                break;
            }
        }
        assert!(quit.send(Command::Quit).is_ok());
    });
    let run = Runner::default()
        .with_timeout(Duration::from_secs(4))
        .run_compiled(graph);
    let joined = script.join();
    drop(run?);
    release.try_recv()?;
    joined.unwrap();
    Ok(())
}

#[test]
fn lost_camera_fails_the_run_and_releases_the_device() -> Result<()> {
    let (released, release) = mpsc::channel();
    let mut app = boomerang::TopologyBuilder::new("capture")?;
    let open: OpenDevice<ReadFrame> = Box::new(move || {
        Ok(Device {
            operation: Box::new(|| anyhow::bail!("camera disconnected")),
            stop: Box::new(move || released.send(()).unwrap()),
        })
    });
    app.component::<Camera>("camera", (Instant::now(), open))?;
    let result = Runner::default()
        .with_timeout(Duration::from_secs(2))
        .run(app.finish()?);
    assert_eq!(result.err().unwrap().to_string(), "camera capture failed");
    release.try_recv()?;
    Ok(())
}

#[test]
fn logical_recording_rejects_the_interactive_keyboard_before_startup() -> Result<()> {
    let app = application::declare()?;
    let error = crate::deployments::synthetic::select(&app, None)?
        .record(replay::capture(&app.streams))
        .compile()
        .unwrap_err();
    assert!(error.to_string().contains("physical actions"), "{error}");
    Ok(())
}

#[test]
fn restored_settings_drive_processing() -> Result<()> {
    use crate::scenario::ScenarioConfig;
    use boomerang::{replay::Mcap, RecordingBundle};
    let app = application::declare()?;
    let mut config = ScenarioConfig::scripted();
    config.initial_mode = Tracking;
    assert!(scripted::select(&app, &config).is_err());
    config.initial_mode = Idle;
    config.freshness_budget = Duration::from_millis(190);
    config.initial_delay = Some(Duration::from_millis(125));
    config.simulated_delay = Duration::from_millis(350);
    let compiled = scripted::select(&app, &config)?
        .record(replay::capture(&app.streams))
        .compile()?;
    let original = Runner::logical().run_compiled(compiled)?.into_recording()?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("settings.mcap");
    let bundle = RecordingBundle::new(config, original)
        .with_source(application::TOPOLOGY, Some("abc123".into()));
    Mcap::write(&path, &bundle)?;
    let fresh = application::declare()?;
    let loaded = Mcap::open(&path)?.load::<ScenarioConfig>(fresh.topology())?;
    assert_eq!(loaded.provenance(), bundle.provenance());
    assert_ne!(loaded.configuration(), &ScenarioConfig::scripted());
    assert_eq!(loaded.configuration(), &config);
    let compiled = replay::select(&fresh, loaded.configuration(), loaded.history())?
        .record(replay::capture(&fresh.streams))
        .compile()?;
    let run = Runner::logical().run_compiled(compiled)?;
    assert!(run.state::<scripted::Script>("commands").is_none());
    assert!(run
        .state::<crate::components::camera::SyntheticCamera>("camera")
        .is_none());
    let events = &run.state::<History>("display").unwrap().0;
    assert_eq!(Some(events[0].settings.delay), config.initial_delay);
    assert!(events
        .iter()
        .any(|event| event.settings.delay == config.simulated_delay));
    let first = events
        .iter()
        .find_map(|update| update.status.observation.as_ref())
        .unwrap();
    assert!(!first.stale);
    assert!(first.latency > ScenarioConfig::scripted().freshness_budget);

    Ok(())
}

#[test]
fn playback_without_references_preserves_immediate_lineage() -> Result<()> {
    let app = application::declare()?;
    let config = crate::scenario::ScenarioConfig::scripted();
    let deployment = scripted::select(&app, &config)?.record(
        boomerang::Recording::persistent()
            .capture(&app.streams.command)
            .capture(&app.streams.frame)
            .finish(),
    );
    let history = Runner::logical()
        .run_compiled(deployment.compile()?)?
        .into_recording()?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("inputs.mcap");
    boomerang::replay::Mcap::write(&path, &boomerang::RecordingBundle::new(config, history))?;
    let child = dir.path().join("child.mcap");
    let grandchild = dir.path().join("grandchild.mcap");
    let replay = || crate::Replay::open(&path);
    let budget = Duration::from_millis(200);
    for invalid in [Duration::ZERO, config.freshness_budget] {
        assert!(replay()?.with_freshness_budget(invalid).is_err());
    }
    assert!(replay()?
        .with_freshness_budget(budget)?
        .with_freshness_budget(Duration::from_millis(300))
        .is_err());
    replay()?.with_freshness_budget(budget)?.record(&child)?;
    crate::Replay::open(&child)?.record(&grandchild)?;
    for (source, output) in [(&path, &child), (&child, &grandchild)] {
        let bundle = boomerang::replay::Mcap::open(output)?
            .load::<crate::scenario::ScenarioConfig>(app.topology())?;
        assert_eq!(bundle.configuration().freshness_budget, budget);
        assert_eq!(
            bundle.recorded_override::<crate::FreshnessOverride>()?,
            (output == &child).then_some(crate::FreshnessOverride {
                original: config.freshness_budget,
                replacement: budget
            })
        );
        assert_eq!(
            bundle.parent_digest(),
            Some(*blake3::hash(&std::fs::read(source)?).as_bytes())
        );
    }
    Ok(())
}
