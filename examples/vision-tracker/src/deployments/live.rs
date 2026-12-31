//! Interactive tracking with device adapters supplied by the host.
use crate::scenario::ScenarioConfig;
use crate::{
    application::Application,
    components::{
        camera::{Camera, ReadFrame},
        commands::Keyboard,
        display::{DisplaySink, Viewer},
        inference::{Detector, DetectorLoop},
        tracker::Clock,
    },
    worker::OpenDevice,
};
use anyhow::Result;
use boomerang::Deployment;
use std::time::Instant;

pub struct Devices {
    pub start: Instant,
    pub delay_ms: Option<u64>,
    pub camera: OpenDevice<ReadFrame>,
    pub detector: DetectorLoop,
    pub viewer: OpenDevice<DisplaySink>,
}

pub fn select(app: &Application, devices: Devices) -> Result<Deployment<'_>> {
    devices.bind(app)?.bind::<Keyboard>(&app.commands, false)
}

impl Devices {
    pub fn bind(self, app: &Application) -> Result<Deployment<'_>> {
        app.deployment(
            Clock(Some(self.start)),
            ScenarioConfig::interactive(self.delay_ms),
        )?
        .bind::<Camera>(&app.camera, (self.start, self.camera))?
        .bind::<Detector>(&app.inference, self.detector)?
        .bind::<Viewer>(&app.display, self.viewer)
    }
}
