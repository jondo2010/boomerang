//! Interactive simulation with a physical keyboard and detector worker.
use crate::scenario::ScenarioConfig;
use crate::{
    application::Application,
    components::{
        camera::SyntheticCamera,
        commands::Keyboard,
        display::Terminal,
        inference::{Synthetic, SyntheticDetector},
        tracker::Clock,
    },
};
use anyhow::Result;
use boomerang::Deployment;
use std::time::Instant;

pub fn select(app: &Application, delay_ms: Option<u64>) -> Result<Deployment<'_>> {
    let clock = Clock(Some(Instant::now()));
    app.deployment(clock, ScenarioConfig::interactive(delay_ms))?
        .bind::<Keyboard>(&app.commands, true)?
        .bind::<SyntheticCamera>(&app.camera, clock)?
        .bind::<SyntheticDetector>(&app.inference, Synthetic)?
        .bind::<Terminal>(&app.display, ())
}
