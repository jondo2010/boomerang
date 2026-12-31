//! Finite scenario with logical timers and simulated inference.
use crate::{
    application::Application,
    components::{
        camera::SyntheticCamera, commands::Script, controls::Delay, display::History,
        inference::SimulatedInference, tracker::Clock,
    },
};
use anyhow::Result;
use boomerang::Deployment;

pub fn select(app: &Application) -> Result<Deployment<'_>> {
    processing(app)?
        .bind::<Script>(&app.commands, ())?
        .bind::<SyntheticCamera>(&app.camera, Clock(None))
}

/// Replay keeps these components and replaces only their incoming streams.
pub(super) fn processing(app: &Application) -> Result<Deployment<'_>> {
    app.deployment(Clock(None), Delay::scripted())?
        .bind::<SimulatedInference>(&app.inference, ())?
        .bind::<History>(&app.display, ())
}
