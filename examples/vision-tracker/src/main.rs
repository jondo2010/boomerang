mod camera;
mod commands;
mod controls;
mod display;
mod inference;
#[cfg(feature = "live")]
mod live;
mod messages;
mod policy;
mod synthetic;
#[cfg(test)]
mod tests;
mod topology;
mod tracker;
mod worker;

use anyhow::Result;
use boomerang_util::runner::RunnerCli;
use clap::Parser;
use display::History;
use topology::Run;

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
    #[command(flatten)]
    live: live::LiveOptions,
    #[command(flatten)]
    runner: RunnerCli,
}

fn main() -> Result<()> {
    let options = TrackerOptions::parse();
    let run = if options.scripted {
        Run::Scripted
    } else if options.synthetic {
        Run::Synthetic {
            delay_ms: options.delay_ms,
        }
    } else {
        return options.live.run(options.runner, options.delay_ms);
    };

    options.runner.dispatch(topology::build(run)?, |result| {
        if options.scripted {
            for update in &result.state::<History>("history").unwrap().0 {
                update.print();
            }
        }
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
        #[arg(long, hide = true, conflicts_with_all = ["scripted", "synthetic"])]
        cpu: bool,
    }

    impl LiveOptions {
        pub fn run(self, _: super::RunnerCli, _: Option<u64>) -> anyhow::Result<()> {
            anyhow::bail!("This build supports --synthetic and --scripted.\n{HELP}")
        }
    }
}
