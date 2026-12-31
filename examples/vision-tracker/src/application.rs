//! Declare the five component roles once. Deployments supply their implementations.
use crate::{
    components::{controls::Delay, tracker::Clock, vision::VisionTracker},
    interfaces::{CameraPorts, CommandPorts, DisplayPorts, InferencePorts, VisionPorts},
    messages::{Command, Frame, Status},
};
use anyhow::Result;
use boomerang::{
    builder::compiler::Instance, prelude::*, topology::InterfacePorts, DeferredApplication,
    Deployment, Stream,
};

pub fn declare() -> Result<Application> {
    let mut app = TopologyBuilder::deferred("vision_tracker")?;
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
        request: app.record_publication(&vision.ports.request)?,
        status: app.record_publication_at("vision/tracker", "status")?,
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
    /// Every deployment runs the same composite with its own time and latency settings.
    pub fn deployment(&self, clock: Clock, delay: Delay) -> Result<Deployment<'_>> {
        self.topology
            .deployment()
            .bind::<VisionTracker>(&self.vision, (clock, delay))
    }
}

pub struct Streams {
    pub command: Stream<Command>,
    pub frame: Stream<Frame>,
    pub request: Stream<Frame>,
    pub status: Stream<Status>,
}
