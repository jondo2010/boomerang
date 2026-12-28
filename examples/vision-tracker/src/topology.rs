//! The VisionTracker composite and its connections to each run's sources and sinks.
use crate::{
    camera::{Camera, ReadFrame, SyntheticCamera},
    commands::{Keyboard, Script},
    controls::{Command, Controls, Delay, Settings},
    display::{DisplaySink, History, Terminal, Update, Viewer, Visualization},
    inference::{Detector, DetectorLoop, SimulatedInference, Synthetic, SyntheticDetector},
    messages::{Frame, Reply},
    tracker::{Clock, Tracker},
    worker::OpenDevice,
};
use boomerang::{prelude::*, ConfiguredGraph};
use std::time::Instant;

// Only the command source, camera, inference backend and sink vary by run.
#[derive(Default, Interface)]
struct VisionPorts {
    command: Input<Command>,
    frame: Input<Frame>,
    reply: Input<Reply>,
    settings: Output<Settings>,
    request: Output<Frame>,
    update: Output<Update>,
}

#[derive(Resources)]
struct VisionChildren {
    controls: Child<Controls>,
    tracker: Child<Tracker>,
    display: Child<Visualization>,
}

struct VisionTracker;

impl Reactor for VisionTracker {
    type Interface = VisionPorts;
    type Resources = VisionChildren;
    type Config = (Clock, Delay);

    fn configure((clock, delay): &Self::Config) -> Result<VisionChildren, Error> {
        Ok(VisionChildren {
            controls: Child::new(*delay)?,
            tracker: Child::new(*clock)?,
            display: Child::new(())?,
        })
    }

    fn connections(
        ports: &ReactorPorts<Self>,
        children: &ReactorChildren<Self>,
    ) -> impl IntoIterator<Item = Connection> {
        [
            connect(&ports.command, &children.controls.command),
            connect(&children.controls.settings, &ports.settings),
            connect(&children.controls.settings, &children.display.settings),
            connect(&ports.frame, &children.tracker.frame),
            connect(&ports.reply, &children.tracker.reply),
            connect(&children.tracker.request, &ports.request),
            connect(&children.tracker.status, &children.display.status),
            connect(&children.display.update, &ports.update),
        ]
    }
}

#[reactions]
impl VisionTracker {
    #[init]
    fn new(_: (Clock, Delay)) -> Self {
        Self
    }
}

pub enum Run {
    Scripted,
    Synthetic {
        delay_ms: Option<u64>,
    },
    #[cfg_attr(not(any(feature = "live", test)), expect(dead_code))]
    Live {
        camera: OpenDevice<ReadFrame>,
        start: Instant,
        detector: DetectorLoop,
        viewer: OpenDevice<DisplaySink>,
        delay_ms: Option<u64>,
    },
}

pub fn build(run: Run) -> anyhow::Result<ConfiguredGraph> {
    let mut app = TopologyBuilder::new("vision_tracker")?;
    let (clock, delay) = match &run {
        Run::Live {
            start, delay_ms, ..
        } => (Clock(Some(*start)), Delay::interactive(*delay_ms)),
        Run::Synthetic { delay_ms } => (Clock(Some(Instant::now())), Delay::interactive(*delay_ms)),
        // Hold a reply across a full 200 ms degraded sampling period.
        Run::Scripted => (
            Clock(None),
            Delay {
                initial_ms: None,
                default_ms: 450,
            },
        ),
    };

    let (source, camera, inference, sink) = match run {
        Run::Live {
            camera,
            start,
            detector,
            viewer,
            ..
        } => (
            app.component::<Keyboard>("keyboard", false)?,
            app.component::<Camera>("camera", (start, camera))?,
            app.component::<Detector>("inference", detector)?,
            app.component::<Viewer>("viewer", viewer)?,
        ),
        Run::Synthetic { .. } => (
            app.component::<Keyboard>("keyboard", true)?,
            app.component::<SyntheticCamera>("camera", clock)?,
            app.component::<SyntheticDetector>("inference", Synthetic)?,
            app.component::<Terminal>("viewer", ())?,
        ),
        Run::Scripted => (
            app.component::<Script>("script", ())?,
            app.component::<SyntheticCamera>("camera", clock)?,
            app.component::<SimulatedInference>("inference", ())?,
            app.component::<History>("history", ())?,
        ),
    };

    let vision = app.component::<VisionTracker>("vision", (clock, delay))?;
    app.connections([
        connect(&source.ports.command, &vision.ports.command),
        connect(&vision.ports.settings, &camera.ports.settings),
        connect(&vision.ports.settings, &inference.ports.settings),
        connect(&camera.ports.frame, &vision.ports.frame),
        connect(&vision.ports.request, &inference.ports.request),
        connect(&inference.ports.reply, &vision.ports.reply),
        connect(&vision.ports.update, &sink.ports.update),
    ])?;
    app.finish()
}
