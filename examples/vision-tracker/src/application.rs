//! Declare the five component roles once. Deployments supply their implementations.
use crate::scenario::ScenarioConfig;
use crate::{
    components::{tracker::Clock, vision::VisionTracker},
    interfaces::{CameraPorts, CommandPorts, DisplayPorts, InferencePorts, VisionPorts},
    messages::{Command, Frame, Reply, Settings, Status},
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
        reply: app.record_delivery(&vision.ports.reply)?,
        settings: app.record_publication(&vision.ports.settings)?,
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
    /// Borrow the declaration for import before selecting a deployment.
    pub fn topology(&self) -> &DeferredApplication {
        &self.topology
    }
    /// Every deployment runs the same composite with its own time and latency settings.
    pub fn deployment(&self, clock: Clock, config: ScenarioConfig) -> Result<Deployment<'_>> {
        config.validate()?;
        self.topology()
            .deployment()
            .bind::<VisionTracker>(&self.vision, (clock, config))
    }
}

pub struct Streams {
    pub command: Stream<Command>,
    pub frame: Stream<Frame>,
    /// Detector responses as delivered to the tracker.
    pub reply: Stream<Reply>,
    /// Control outputs that configure inference and camera providers.
    pub settings: Stream<Settings>,
    pub request: Stream<Frame>,
    pub status: Stream<Status>,
}
