use crate::{
    application::{self, Devices, Display},
    components::{
        camera::{Camera, ReadFrame},
        inference,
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
use std::{sync::mpsc, thread, time::Duration};

#[test]
fn tracker_cli_distinguishes_live_and_replay_recording() -> Result<()> {
    for args in [
        &["--synthetic", "--fast-forward"][..],
        &["--replay", "file"],
        &["--replay", "file", "--cpu", "--headless"],
        &["--record", "file"],
        &["--record", "file", "--headless"],
        &["--headless"],
        &["--record", "file", "--cpu", "--delay-ms", "125"],
    ] {
        TrackerOptions::try_parse_from(["tracker"].into_iter().chain(args.iter().copied()))?;
    }
    for args in [
        &["--headless", "--synthetic"][..],
        &["--replay", "file", "--record", "out"],
        &["--replay", "file", "--fast-forward"],
        &["--record", "file", "--reaction-graph"],
        &["--record", "file", "--timeout", "1s"],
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

fn test_camera() -> OpenDevice<ReadFrame> {
    Box::new(|| {
        let (stop, stopped) = mpsc::channel::<()>();
        Ok(Device {
            operation: Box::new(move |clock| {
                match stopped.recv_timeout(Duration::from_millis(20)) {
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        Ok((clock.elapsed(), crate::synthetic::scene(false)))
                    }
                    _ => anyhow::bail!("read interrupted"),
                }
            }),
            stop: Box::new(move || drop(stop)),
        })
    })
}

#[test]
fn failed_inference_preserves_previous_recording() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("session.mcap");
    std::fs::write(&path, b"previous")?;
    let app = application::declare()?;
    let config = crate::LiveConfig::new(None, true);
    let deployment = app.live(
        config.scenario,
        test_camera(),
        inference::worker(|_| anyhow::bail!("detector unavailable")),
        Display::Headless,
    )?;
    let graph = app
        .profiles(app.inputs()?)?
        .prepare(boomerang::InputMode::Record(path.clone()), None, config)?
        .compile(deployment)?;
    let run = Runner::default()
        .with_timeout(Duration::from_secs(3))
        .run_compiled(graph);
    assert_eq!(run.err().unwrap().to_string(), "inference worker failed");
    assert_eq!(std::fs::read(path)?, b"previous");
    assert_eq!(std::fs::read_dir(dir.path())?.count(), 1);
    Ok(())
}

#[test]
fn disconnected_worker_fails_the_run() -> Result<()> {
    let app = application::declare()?;
    let graph = app
        .live(
            crate::ScenarioConfig::interactive(Some(150)),
            test_camera(),
            Box::new(|worker, reply, _| {
                let (frame, delay) = worker.recv_timeout(Duration::from_secs(2)).unwrap();
                assert_eq!(delay, Duration::from_millis(150));
                // The first transfer succeeded. Only the next transfer can report failure.
                drop(worker);
                reply
                    .send(Reply {
                        id: frame.id,
                        detections: Ok(Vec::new()).into(),
                    })
                    .unwrap();
            }),
            Display::Headless,
        )?
        .compile()?;
    let run = Runner::default()
        .with_timeout(Duration::from_secs(3))
        .run_compiled(graph);
    assert_eq!(run.err().unwrap().to_string(), "effect outcome failed");
    Ok(())
}

// Record the source tags for comparison with the zero-delay command deliveries.
#[derive(Reactor)]
#[reactor(interface = CommandPorts, resources = TestKeys, config = mpsc::Sender<PhysicalSender<Command>>)]
struct TestCommands(Vec<Tag>);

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
        Self(Vec::new())
    }

    #[reaction]
    fn forward(
        &mut self,
        #[trigger(key)] key: &Command,
        tag: Tag,
        mut command: Out<Command>,
    ) -> ReactionResult {
        self.0.push(tag);
        command.set(*key)
    }
}

#[test]
fn one_recording_reproduces_the_incident_and_recomputes_inference() -> Result<()> {
    use crate::components::{camera::controlled::ControlledCamera, display::Viewer};
    use boomerang::replay::Mcap;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("session.mcap");
    let config = crate::LiveConfig::new(None, true);
    let (replaced, pending) = mpsc::channel();
    let (output, updates) = mpsc::channel();
    let (stop, stopped) = mpsc::channel();
    let (released, release) = mpsc::channel();
    let (sample, sampled) = mpsc::channel();
    let app = application::declare()?;
    let devices = Devices {
        camera: Box::new(move || {
            let mut frames = [vec![0, 0, 0], vec![1, 2, 3]].into_iter().enumerate();
            Ok(Device {
                operation: Box::new(move |clock| {
                    if let Some((index, rgb)) = frames.next() {
                        if index == 1 {
                            thread::sleep(Duration::from_millis(10));
                        }
                        let captured = clock.elapsed();
                        if index == 1 {
                            sample.send(captured)?;
                            thread::sleep(Duration::from_millis(110));
                        }
                        return Ok((
                            captured,
                            Image {
                                width: 1,
                                height: 1,
                                rgb,
                            },
                        ));
                    }
                    replaced.send(())?;
                    stopped.recv_timeout(Duration::from_secs(5))?;
                    released.send(())?;
                    anyhow::bail!("read interrupted")
                }),
                stop: Box::new(move || {
                    let _ = stop.send(());
                }),
            })
        }),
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
    let deployment = app
        .processing(
            config.scenario,
            devices.detector,
            Display::Viewer(devices.viewer),
        )?
        .bind::<ControlledCamera>(&app.camera, (devices.camera, pending))?
        .bind::<TestCommands>(&app.commands, sender)?;
    let graph = app
        .profiles(app.inputs()?)?
        .prepare(boomerang::InputMode::Record(path.clone()), None, config)?
        .compile(deployment)?;
    let script = thread::spawn(move || {
        let limit = Duration::from_secs(2);
        let keys = input.recv_timeout(limit).unwrap();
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
        assert!(keys.send(Command::Delay).is_ok());
        loop {
            let update = updates.recv_timeout(limit).unwrap();
            if !update.settings.delay.is_zero() {
                break;
            }
        }
        // Leave enough time for a fresh physical reply in the second run.
        thread::sleep(Duration::from_millis(200));
        assert!(keys.send(Command::Quit).is_ok());
    });
    let run = Runner::default()
        .with_timeout(Duration::from_secs(4))
        .run_compiled(graph);
    let joined = script.join();
    let run = run?;
    let delivered = run.state::<ControlledCamera>("camera").unwrap().delivered;
    let tags = run.state::<TestCommands>("commands").unwrap().0.clone();
    let report = run.recording_report().unwrap();
    assert!(report.failure.is_none());
    let boundary = report.boundary.unwrap();
    drop(run);
    release.try_recv()?;
    joined.unwrap();

    let inspected = Mcap::inspect(&path, Some("vision/frame"))?.recording;
    assert_eq!(inspected.streams.len(), 9);
    let fresh = application::declare()?;
    let loaded = Mcap::open(&path)?.load::<crate::LiveConfig>(fresh.topology())?;
    assert_eq!(loaded.configuration(), &config);
    assert_eq!(
        loaded.provenance().topology.as_deref(),
        Some(application::TOPOLOGY)
    );
    let history = loaded.history();
    let [frame] = history.events(&fresh.streams.frame)? else {
        panic!("expected one delivered frame after camera slot replacement")
    };
    assert_eq!(Some(frame.tag), delivered);
    assert_eq!(frame.value.id, 2);
    assert_eq!(frame.value.captured, sampled.try_recv()?);
    assert!(frame.value.captured <= frame.tag.offset());
    assert_eq!(
        *frame.value.image,
        Image {
            width: 1,
            height: 1,
            rgb: vec![1, 2, 3]
        }
    );
    let stream = inspected
        .streams
        .iter()
        .find(|s| s.channel.path == "vision/frame")
        .unwrap();
    assert_eq!(stream.first, Some(frame.tag));
    let modes = history.events(&fresh.streams.mode)?;
    let watchdog = history.events(&fresh.streams.watchdog)?;
    assert_eq!(modes.len(), 1);
    assert_eq!(modes[0].tag, watchdog[0].tag);
    assert_eq!(modes[0].value, "degraded");
    let commands = history.events(&fresh.streams.command)?;
    assert_eq!(
        commands.iter().map(|e| e.value).collect::<Vec<_>>(),
        [Command::Delay, Command::Quit]
    );
    assert_eq!(commands.iter().map(|e| e.tag).collect::<Vec<_>>(), tags);
    assert!(frame.tag < commands[0].tag);
    // Native shutdown can use a later clock sample than the Quit delivery.
    assert!(boundary > commands[1].tag);
    assert_eq!(history.requested_boundary()?, boundary);

    let copy = dir.path().join("copy.mcap");
    Mcap::write(&copy, &loaded)?;
    fresh.profiles(fresh.inputs()?)?.prepare(
        boomerang::InputMode::Replay(copy),
        Some("tracker"),
        config,
    )?;
    let isolated = fresh.profiles(fresh.inputs()?)?.prepare(
        boomerang::InputMode::Replay(path.clone()),
        Some("tracker"),
        config,
    )?;
    let replay = isolated
        .compile(fresh.tracker(config.scenario)?)?
        .run_logical(None)?;
    let report = replay.replay_report().unwrap();
    assert!(report.first_difference().is_none(), "{report:?}");
    assert_eq!(report.stop, Some(boomerang::ReplayStop::Shutdown));
    assert_eq!(report.horizon, boundary);
    for stream in &inspected.streams {
        assert!(
            report
                .matched
                .iter()
                .any(
                    |(p, n)| p.port().to_canonical_string() == stream.channel.path
                        && *n == stream.count
                ),
            "{}",
            stream.channel.path
        );
    }
    assert!(replay.state::<inference::Detector>("inference").is_none());
    drop(replay);
    // Recompute with a larger budget. The original reply must stay out of this run.
    let playback = |detector| -> Result<_> {
        let inputs = fresh.inputs()?.resolve_config(|original, effective| {
            effective.select(original, config.backend, Some(2000))
        });
        let session = fresh.profiles(inputs)?.prepare(
            boomerang::InputMode::Replay(path.clone()),
            None,
            config,
        )?;
        let deployment = fresh.live(
            session.config().scenario,
            Box::new(|| panic!("camera opened during replay")),
            detector,
            Display::Headless,
        )?;
        Runner::default().run_compiled(session.compile(deployment)?)
    };
    let detector = inference::worker(|image| {
        assert_eq!(image.rgb, [1, 2, 3]);
        Ok(Vec::new())
    });
    let replay = playback(detector)?;
    let totals = replay
        .state::<crate::components::tracker::Tracker>("vision/tracker")
        .unwrap()
        .totals;
    assert_eq!(
        (
            totals.requests,
            totals.replies,
            totals.stale,
            totals.transitions
        ),
        (1, 1, 0, 0)
    );
    assert!(totals.max_age > config.scenario.freshness_budget);
    assert_eq!(totals.age_ns, totals.max_age.as_nanos());
    assert!(replay.state::<Camera>("camera").is_none());
    assert!(replay
        .state::<crate::components::commands::Keyboard>("commands")
        .is_none());
    assert!(replay.state::<Viewer>("display").is_none());
    drop(replay);

    // Quit must release the worker even when the last request has no reply.
    let blocked: inference::DetectorLoop = Box::new(|requests, _, stopped| {
        let (frame, _) = requests.recv().unwrap();
        assert_eq!(frame.id, 2);
        assert!(stopped.recv().is_err());
    });
    let replay = playback(blocked)?;
    let totals = replay
        .state::<crate::components::tracker::Tracker>("vision/tracker")
        .unwrap()
        .totals;
    assert_eq!((totals.requests, totals.replies), (1, 0));
    Ok(())
}

#[test]
fn lost_camera_fails_the_run_and_releases_the_device() -> Result<()> {
    let (released, release) = mpsc::channel();
    let mut app = boomerang::ApplicationBuilder::immediate("capture")?;
    let open: OpenDevice<ReadFrame> = Box::new(move || {
        Ok(Device {
            operation: Box::new(|_| anyhow::bail!("camera disconnected")),
            stop: Box::new(move || released.send(()).unwrap()),
        })
    });
    app.component::<Camera>("camera", open)?;
    let result = Runner::default()
        .with_timeout(Duration::from_secs(2))
        .run(app.finish()?);
    assert_eq!(result.err().unwrap().to_string(), "camera capture failed");
    release.try_recv()?;
    Ok(())
}

/// A controlled camera supplies frames at 30 Hz. Retain output only for explicit CLI qualification.
#[test]
#[ignore = "manual capture throughput and resident memory qualification"]
fn qualify_incident_capture() -> Result<()> {
    use boomerang::{
        replay::{Compression, Mcap},
        InputMode,
    };
    use std::{env, path::PathBuf, time::Instant};
    let output = PathBuf::from(env::var("TRACKER_CAPTURE")?);
    anyhow::ensure!(!output.exists(), "output already exists");
    let seconds = env::var("TRACKER_SECONDS")?.parse::<u64>()?;
    let limit = env::var("TRACKER_LIMIT")?.parse::<u64>()?;
    let codec = if env::var_os("TRACKER_ZSTD").is_some() {
        Compression::Zstd
    } else {
        Compression::None
    };
    let app = application::declare()?;
    let config = crate::LiveConfig::new(None, true);
    let mut sample = None;
    if let Ok(source) = env::var("TRACKER_SAMPLE") {
        Mcap::open(source)?.stream_with::<crate::LiveConfig>(app.topology(), |_, _, value| {
            if sample.is_none() {
                if let Some(frame) = value.downcast_ref::<crate::Frame>() {
                    sample = Some(frame.image.clone());
                }
            }
            Ok(())
        })?;
    }
    let rgb = sample.map_or_else(|| vec![128; 640 * 480 * 3], |image| image.rgb.clone());
    assert_eq!(rgb.len(), 640 * 480 * 3);
    let (sender, input) = mpsc::channel();
    let camera: OpenDevice<ReadFrame> = Box::new(move || {
        let mut deadline = Instant::now();
        Ok(Device {
            operation: Box::new(move |clock| {
                deadline += crate::FRAME_PERIOD;
                thread::sleep(deadline.saturating_duration_since(Instant::now()));
                Ok((
                    clock.elapsed(),
                    Image {
                        width: 640,
                        height: 480,
                        rgb: rgb.clone(),
                    },
                ))
            }),
            stop: Box::new(|| {}),
        })
    });
    let detector = inference::worker(|_| {
        Ok(vec![Detection {
            class: ObjectClass::Person,
            confidence: 0.95,
            min: [0.; 2],
            size: [1.; 2],
        }])
    });
    let deployment = app
        .processing(config.scenario, detector, Display::Headless)?
        .bind::<Camera>(&app.camera, camera)?
        .bind::<TestCommands>(&app.commands, sender)?;
    let destination = Mcap::create(&output)?.file_bytes(limit).compression(codec);
    let compiled = app
        .profiles(app.inputs()?)?
        .prepare(InputMode::Destination(destination), None, config)?
        .compile(deployment)?;
    let script = thread::spawn(move || {
        let Ok(keys) = input.recv_timeout(Duration::from_secs(2)) else {
            return;
        };
        for wait in [600, 400] {
            thread::sleep(Duration::from_millis(wait));
            if keys.send(Command::Delay).is_err() {
                return;
            }
        }
        thread::sleep(Duration::from_secs(seconds.saturating_sub(1)));
        let _ = keys.send(Command::Quit);
    });
    let start = Instant::now();
    let run = compiled.run(Default::default())?;
    let elapsed = start.elapsed();
    let report = run.recording_report().unwrap();
    println!(
        "{report}\nElapsed {elapsed:?}, peak queue {} bytes",
        report.peak_queued_bytes
    );
    assert!(report.bytes <= limit);
    drop(run);
    script.join().unwrap();
    Ok(())
}
