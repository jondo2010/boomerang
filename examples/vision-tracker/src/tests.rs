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

#[test]
fn disconnected_worker_fails_the_run() -> Result<()> {
    let app = application::declare()?;
    let graph = app
        .live(
            crate::ScenarioConfig::interactive(Some(150)),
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
            }),
            Box::new(|worker, reply, _| {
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
fn live_capture_records_only_delivered_inputs_and_preserves_stale_frame_identity() -> Result<()> {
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
    let graph = app
        .processing(
            config.scenario,
            None,
            devices.detector,
            Display::Viewer(devices.viewer),
        )?
        .bind::<ControlledCamera>(&app.camera, (devices.camera, pending))?
        .bind::<TestCommands>(&app.commands, sender)?
        .record(config.capture(&app.streams, &path)?)
        .compile()?;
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
    assert_eq!(inspected.streams.len(), 2);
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

    // The same capture now has a larger budget. Only new detector outputs can
    // produce a fresh observation because the file has no reply channel.
    let footage = crate::footage::Footage::open(&fresh, Mcap::open(&path)?, Some(2000))?;
    let detector = inference::worker(|image| {
        assert_eq!(image.rgb, [1, 2, 3]);
        Ok(Vec::new())
    });
    let replay =
        Runner::default().run_compiled(footage.compile(&fresh, detector, Display::Headless)?)?;
    let totals = footage.results(&replay)?;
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
    let replay =
        Runner::default().run_compiled(footage.compile(&fresh, blocked, Display::Headless)?)?;
    let totals = footage.results(&replay)?;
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
