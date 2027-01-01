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

/// Select the original execution, a reference capture, or the isolated vision root.
pub(crate) enum Mode {
    Ordinary,
    Reference,
    Isolated(Option<boomerang::FeedbackPolicy>),
}

pub(crate) fn compile(
    app: &Application,
    config: &ScenarioConfig,
    reference: &Recording,
    mode: Mode,
    save: bool,
) -> Result<boomerang::CompiledApplication> {
    use boomerang::CaptureBoundary;

    let streams = &app.streams;
    let boundary = || app.topology().boundary([app.vision.id()]);
    match mode {
        Mode::Ordinary => select(app, config, reference)?
            .record(capture(streams))
            .compile(),
        Mode::Reference => {
            let capture = Recording::persistent()
                .capture_boundary(&boundary()?)?
                .capture(&streams.status)
                .finish();
            select(app, config, reference)?.record(capture).compile()
        }
        Mode::Isolated(policy) => {
            let boundary = boundary()?;
            let mut replay = boomerang::Replay::from(reference)
                .boundary(&boundary)
                .compare(&streams.status);
            if let Some(policy) = policy {
                replay = replay.feedback(policy);
            }
            let mut deployment = app.deployment(Clock(None), *config)?.replay(replay)?;
            if save {
                // The isolated deployment has no returning paths. Retain both
                // outgoing histories explicitly for independent comparison.
                deployment = deployment.record(
                    Recording::persistent()
                        .capture_boundary(&boundary)?
                        .capture(&streams.status)
                        .capture(&streams.request)
                        .capture(&streams.settings)
                        .finish(),
                );
            }
            deployment.compile()
        }
    }
}
