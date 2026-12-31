mod application;
mod components;
mod deployments;
mod execution;
mod interfaces;
#[cfg(feature = "live")]
mod live;
mod messages;
mod policy;
mod synthetic;
#[cfg(test)]
mod tests;
mod verification;
mod worker;

use anyhow::Result;
use boomerang_util::runner::RunnerCli;
use clap::Parser;

#[derive(Parser)]
struct TrackerOptions {
    /// Run the keyboard-driven synthetic camera.
    #[arg(long, conflicts_with = "scripted")]
    synthetic: bool,
    /// Start with extra inference latency. Press d to toggle it.
    #[arg(long, conflicts_with = "scripted")]
    delay_ms: Option<u64>,
    /// Replace the keyboard and worker with a finite logical scenario.
    #[arg(long)]
    scripted: bool,
    /// Verify a fresh execution against the scripted logical trace.
    #[arg(long, requires_all = ["scripted", "fast_forward"], conflicts_with_all = ["timeout", "reaction_graph"])]
    check_replay: bool,
    #[command(flatten)]
    live: live::LiveOptions,
    #[command(flatten)]
    runner: RunnerCli,
}

fn main() -> Result<()> {
    let options = TrackerOptions::parse();
    let app = application::declare()?;
    let deployment = if options.scripted {
        deployments::scripted::select(&app)?
    } else if options.synthetic {
        deployments::synthetic::select(&app, options.delay_ms)?
    } else {
        let Some(devices) = options
            .live
            .prepare(options.runner.graph_only(), options.delay_ms)?
        else {
            return Ok(());
        };
        deployments::live::select(&app, devices)?
    };
    execution::run(options.runner, &app, deployment, options.check_replay)
}

#[cfg(not(feature = "live"))]
mod live {
    const HELP: &str =
        "For live tracking, run `cargo run --profile examples -p vision-tracker --features live`.";

    #[derive(clap::Args)]
    #[command(after_help = HELP)]
    pub struct LiveOptions {
        #[arg(long, hide = true, conflicts_with_all = ["scripted", "synthetic"])]
        cpu: bool,
    }

    impl LiveOptions {
        pub fn prepare(
            self,
            _: bool,
            _: Option<u64>,
        ) -> anyhow::Result<Option<crate::deployments::live::Devices>> {
            anyhow::bail!("This build supports --synthetic and --scripted.\n{HELP}")
        }
    }
}
