//! Replay recorded deliveries to the tracker.
use crate::{
    application::{Application, Streams},
    components::{display::History, inference::SimulatedInference, tracker::Clock},
    scenario::ScenarioConfig,
};
use anyhow::Result;
use boomerang::{Capture, Deployment, Recording};

pub fn capture(streams: &Streams) -> Capture {
    Recording::persistent()
        .capture(&streams.command)
        .capture(&streams.frame)
        .capture(&streams.request)
        .capture(&streams.status)
        .finish()
}

pub fn select<'a>(
    app: &'a Application,
    config: &ScenarioConfig,
    reference: &'a Recording,
) -> Result<Deployment<'a>> {
    processing(app, config)?
        .include_only([app.vision.id(), app.inference.id(), app.display.id()])?
        .replay_from(reference)?
        .guard_termination(reference)
}

pub(super) fn processing<'a>(
    app: &'a Application,
    config: &ScenarioConfig,
) -> Result<Deployment<'a>> {
    app.deployment(Clock(None), *config)?
        .bind::<SimulatedInference>(&app.inference, ())?
        .bind::<History>(&app.display, ())
}
