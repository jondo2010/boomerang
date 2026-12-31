//! Vision tracker application and independent scenario authoring.
mod application;
mod components;
mod deployments;
mod execution;
mod interfaces;
#[cfg(feature = "live")]
mod live;
mod messages;
mod policy;
mod scenario;
mod synthetic;
#[cfg(test)]
mod tests;
mod worker;

#[cfg(test)]
#[path = "bin/vision-tracker-scenario/schedule.rs"]
mod schedule;

pub use application::declare;
pub use messages::{Command, Frame};
pub use policy::Phase;
pub use scenario::ScenarioConfig;
pub use synthetic::{scene, FRAME_PERIOD};

use anyhow::Result;
use boomerang_util::runner::RunnerCli;
use clap::Parser;

#[derive(Parser)]
#[command(group(clap::ArgGroup::new("playback")
    .args(["replay", "record"])
    .multiple(true)
    .conflicts_with_all(["synthetic", "delay_ms", "cpu", "timeout", "reaction_graph"])))]
struct TrackerOptions {
    /// Run the keyboard-driven synthetic camera.
    #[arg(long)]
    synthetic: bool,
    /// Start with extra inference latency. Press d to toggle it.
    #[arg(long)]
    delay_ms: Option<u64>,
    /// Save the complete replay execution to MCAP.
    #[arg(long, requires = "replay")]
    record: Option<std::path::PathBuf>,
    /// Recompute results from MCAP at logical speed.
    #[arg(long)]
    replay: Option<std::path::PathBuf>,
    #[command(flatten)]
    live: live::LiveOptions,
    #[command(flatten)]
    runner: RunnerCli,
}

/// Run the tracker with the selected providers.
pub fn run() -> Result<()> {
    let options = TrackerOptions::parse();
    if let Some(path) = options.replay {
        anyhow::ensure!(!options.runner.graph_only(), "replay requires execution");
        return execution::replay_file(&path, options.record.as_deref());
    }
    let app = application::declare()?;
    let deployment = if options.synthetic {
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
    options
        .runner
        .dispatch_compiled(deployment.compile()?, |runner, compiled| {
            runner.run_compiled(compiled)?;
            Ok(())
        })
}

#[cfg(not(feature = "live"))]
mod live {
    const HELP: &str =
        "For live tracking, run `cargo run --profile examples -p vision-tracker --features live`.";

    #[derive(clap::Args)]
    #[command(after_help = HELP)]
    pub struct LiveOptions {
        #[arg(long, hide = true, conflicts_with = "synthetic")]
        cpu: bool,
    }

    impl LiveOptions {
        pub fn prepare(
            self,
            _: bool,
            _: Option<u64>,
        ) -> anyhow::Result<Option<crate::deployments::live::Devices>> {
            anyhow::bail!("This build supports --synthetic and --replay.\n{HELP}")
        }
    }
}
