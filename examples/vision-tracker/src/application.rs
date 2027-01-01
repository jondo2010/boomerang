//! Declare the five component roles once. Deployments supply their implementations.
use crate::scenario::ScenarioConfig;
use crate::{
    components::{
        camera::{Camera, ReadFrame, SyntheticCamera},
        commands::Keyboard,
        display::{DisplaySink, Terminal, Viewer},
        inference::{self, Detector, DetectorLoop},
        vision::VisionTracker,
    },
    interfaces::{CameraPorts, CommandPorts, DisplayPorts, InferencePorts, VisionPorts},
    messages::{Command, Frame},
    worker::OpenDevice,
};
use anyhow::Result;
use boomerang::{
    builder::compiler::Instance, prelude::*, topology::InterfacePorts, DeferredApplication,
    Deployment, Stream,
};

/// Stable topology name for declarations and recording provenance.
pub const TOPOLOGY: &str = "vision_tracker";

pub fn declare() -> Result<Application> {
    let mut app = TopologyBuilder::deferred(TOPOLOGY)?;
    let commands = app.contract::<CommandPorts>("commands")?;
    let camera = app.contract::<CameraPorts>("camera")?;
    let vision = app.contract::<VisionPorts>("vision")?;
    let inference = app.contract::<InferencePorts>("inference")?;
    let display = app.contract::<DisplayPorts>("display")?;

    app.connections([
        connect(&commands.ports.command, &vision.ports.command),
        connect(&vision.ports.settings, &camera.ports.settings),
        connect(&vision.ports.settings, &inference.ports.settings),
        connect(&camera.ports.frame, &vision.ports.frame),
        connect(&vision.ports.request, &inference.ports.request),
        connect(&inference.ports.reply, &vision.ports.reply),
        connect(&vision.ports.update, &display.ports.update),
    ])?;

    // Only deployments that activate these streams retain values.
    let streams = Streams {
        command: app.record_delivery(&vision.ports.command)?,
        frame: app.record_delivery(&vision.ports.frame)?,
    };
    Ok(Application {
        topology: app.finish()?,
        commands,
        camera,
        vision,
        inference,
        display,
        streams,
    })
}

type Role<I> = Instance<<I as InterfacePorts>::Ports>;

pub struct Application {
    topology: DeferredApplication,
    pub commands: Role<CommandPorts>,
    pub camera: Role<CameraPorts>,
    pub vision: Role<VisionPorts>,
    pub inference: Role<InferencePorts>,
    pub display: Role<DisplayPorts>,
    pub streams: Streams,
}

impl Application {
    /// Borrow the declaration for import before selecting a deployment.
    pub fn topology(&self) -> &DeferredApplication {
        &self.topology
    }

    // Live inputs and recorded deliveries drive the same tracker and detector.
    pub(crate) fn processing(
        &self,
        config: ScenarioConfig,
        report_until: Option<Tag>,
        detector: DetectorLoop,
        display: Display,
    ) -> Result<Deployment<'_>> {
        config.validate()?;
        let deployment = self
            .topology
            .deployment()
            .bind::<VisionTracker>(&self.vision, (config, report_until))?
            .bind::<Detector>(&self.inference, detector)?;
        match display {
            Display::Viewer(open) => deployment.bind::<Viewer>(&self.display, open),
            Display::Headless => {
                deployment.bind::<crate::components::display::Headless>(&self.display, ())
            }
            Display::Terminal => deployment.bind::<Terminal>(&self.display, ()),
        }
    }

    pub(crate) fn live(
        &self,
        config: ScenarioConfig,
        camera: OpenDevice<ReadFrame>,
        detector: DetectorLoop,
        display: Display,
    ) -> Result<Deployment<'_>> {
        self.processing(config, None, detector, display)?
            .bind::<Camera>(&self.camera, camera)?
            .bind::<Keyboard>(&self.commands, false)
    }

    pub(crate) fn synthetic(&self, config: ScenarioConfig) -> Result<Deployment<'_>> {
        let detector = inference::worker(|image| Ok(crate::synthetic::detect(image)));
        self.processing(config, None, detector, Display::Terminal)?
            .bind::<SyntheticCamera>(&self.camera, ())?
            .bind::<Keyboard>(&self.commands, true)
    }
}

pub(crate) enum Display {
    Viewer(OpenDevice<DisplaySink>),
    Headless,
    Terminal,
}

pub(crate) struct Devices {
    pub camera: OpenDevice<ReadFrame>,
    pub detector: DetectorLoop,
    pub viewer: OpenDevice<DisplaySink>,
}

pub struct Streams {
    pub command: Stream<Command>,
    pub frame: Stream<Frame>,
}
