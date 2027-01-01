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
    messages::{
        Command, Frame, FrameRef, Reply, ReplyDecision, Settings, Status, StatusEvidence,
        WatchdogDecision,
    },
    worker::OpenDevice,
};
use anyhow::Result;
use boomerang::{
    builder::compiler::Instance, prelude::*, topology::InterfacePorts, Deployment, Stream,
};

/// Stable topology name for declarations and recording provenance.
pub const TOPOLOGY: &str = "vision_tracker";

pub fn declare() -> Result<VisionTrackerApp> {
    let mut app = ApplicationBuilder::new(TOPOLOGY)?;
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
        request: app.project_publication::<Frame, FrameRef>(&vision.ports.request)?,
        settings: app.record_publication(&vision.ports.settings)?,
        status: app.project_publication_at::<Status, StatusEvidence>("vision/tracker", "status")?,
        mode: app.record_mode("vision/tracker", "modes")?,
        watchdog: app.record_publication_at("vision/tracker", "watchdog_decision")?,
        decision: app.record_publication_at("vision/tracker", "reply_decision")?,
    };
    Ok(VisionTrackerApp {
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

pub struct VisionTrackerApp {
    topology: boomerang::Application,
    pub commands: Role<CommandPorts>,
    pub camera: Role<CameraPorts>,
    pub vision: Role<VisionPorts>,
    pub inference: Role<InferencePorts>,
    pub display: Role<DisplayPorts>,
    pub streams: Streams,
}

impl VisionTrackerApp {
    /// Borrow the declaration for import before selecting a deployment.
    pub fn topology(&self) -> &boomerang::Application {
        &self.topology
    }

    /// Declare the two inputs that replace the physical producers.
    pub(crate) fn inputs(&self) -> Result<boomerang::InputProfile<'_, crate::LiveConfig>> {
        use crate::messages::{CommandOrder, FrameOrder};
        let mut inputs = self
            .topology
            .inputs()
            .with_source_revision(option_env!("VISION_TRACKER_REVISION"));
        inputs.checked_delivery(
            &self.camera,
            &self.streams.frame,
            FrameOrder::default(),
            FrameOrder::validate,
            |_| Ok(()),
        )?;
        inputs.checked_delivery_with_stop(
            &self.commands,
            &self.streams.command,
            CommandOrder::default(),
            CommandOrder::validate,
            |order, external| if external { Ok(()) } else { order.finish() },
        )?;
        Ok(inputs)
    }

    pub(crate) fn profiles<'a>(
        &'a self,
        inputs: boomerang::InputProfile<'a, crate::LiveConfig>,
    ) -> Result<boomerang::InputProfiles<'a, crate::LiveConfig>> {
        let mut profiles =
            boomerang::InputProfiles::new("footage", inputs).free_space_floor(512 << 20);
        profiles.isolated("tracker", self.topology.boundary([self.vision.id()])?)?;
        let s = &self.streams;
        profiles.publication("tracker", &s.request)?;
        profiles.publication("tracker", &s.settings)?;
        profiles.publication("tracker", &s.status)?;
        profiles.publication("tracker", &s.watchdog)?;
        profiles.publication("tracker", &s.decision)?;
        profiles.publication("tracker", &s.mode)?;
        crate::messages::FrameHistory::bind(
            &mut profiles,
            &s.frame,
            &s.request,
            &s.reply,
            &s.status,
        )?;
        Ok(profiles)
    }

    pub(crate) fn tracker(&self, config: ScenarioConfig) -> Result<Deployment<'_>> {
        config.validate()?;
        self.topology
            .deployment()
            .bind::<VisionTracker>(&self.vision, config)
    }

    // Live inputs and recorded deliveries drive the same tracker and detector.
    pub(crate) fn processing(
        &self,
        config: ScenarioConfig,
        detector: DetectorLoop,
        display: Display,
    ) -> Result<Deployment<'_>> {
        let deployment = self
            .tracker(config)?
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
        self.processing(config, detector, display)?
            .bind::<Camera>(&self.camera, camera)?
            .bind::<Keyboard>(&self.commands, false)
    }

    pub(crate) fn synthetic(&self, config: ScenarioConfig) -> Result<Deployment<'_>> {
        let detector = inference::worker(|image| Ok(crate::synthetic::detect(image)));
        self.processing(config, detector, Display::Terminal)?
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
    pub reply: Stream<Reply>,
    request: Stream<Frame>,
    settings: Stream<Settings>,
    status: Stream<Status>,
    pub(crate) mode: Stream<String>,
    pub(crate) watchdog: Stream<WatchdogDecision>,
    decision: Stream<ReplyDecision>,
}
