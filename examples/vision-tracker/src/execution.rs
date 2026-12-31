//! Compile each selected deployment and run it with the hosted scheduler.
use crate::{
    application::Application, components::display::History, deployments::replay, verification,
};
use anyhow::{ensure, Result};
use boomerang::Deployment;
use boomerang_util::runner::{Runner, RunnerCli};

pub fn run(
    cli: RunnerCli,
    app: &Application,
    deployment: Deployment<'_>,
    check_replay: bool,
) -> Result<()> {
    let streams = &app.streams;
    let deployment = if check_replay {
        // Graph export can also come from BOOM_REACTION_GRAPH.
        ensure!(!cli.graph_only(), "--check-replay requires execution");
        deployment.record(replay::capture(streams))
    } else {
        deployment
    };

    cli.dispatch_compiled(deployment.compile()?, |runner, compiled| {
        let run = runner.run_compiled(compiled)?;
        if !check_replay {
            if let Some(history) = run.state::<History>("display") {
                for update in &history.0 {
                    update.print();
                }
            }
            return Ok(());
        }

        let original = run.into_recording()?;
        let quit = verification::quit_tag(streams, &original)?;
        let replay = replay::select(app, &original)?
            .record(replay::capture(streams))
            .compile()?;
        let actual = Runner::logical().run_compiled(replay)?.into_recording()?;
        verification::compare(streams, &original, &actual, quit)
    })
}
