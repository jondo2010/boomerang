//! Track people from a camera or replay recorded camera inputs.
mod application;
mod components;
mod footage;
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

pub use application::declare;
pub use messages::{Command, Frame};
pub use policy::Phase;
pub use scenario::{DetectorBackend, LiveConfig, ScenarioConfig};
pub use synthetic::{scene, FRAME_PERIOD};

use anyhow::Result;
use boomerang_util::runner::RunnerCli;
use clap::Parser;

#[derive(Parser)]
#[command(group(clap::ArgGroup::new("execution")
    .args(["replay", "record"])
    .conflicts_with_all(["synthetic", "timeout", "reaction_graph", "fast_forward"])))]
struct TrackerOptions {
    /// Run the keyboard-driven synthetic camera.
    #[arg(long)]
    synthetic: bool,
    /// Start with extra inference latency. Press d to toggle it.
    #[arg(long)]
    delay_ms: Option<u64>,
    /// Save delivered camera frames and keyboard commands to MCAP.
    #[arg(long)]
    record: Option<std::path::PathBuf>,
    /// Override the recording's freshness limit in milliseconds.
    #[arg(long, requires = "replay", value_parser = clap::value_parser!(u64).range(1..))]
    freshness_budget_ms: Option<u64>,
    /// Run live tracking, recording or replay without the Rerun viewer.
    #[arg(long, conflicts_with = "synthetic")]
    headless: bool,
    /// Run Burn on recorded camera inputs at native speed.
    #[arg(long, conflicts_with = "delay_ms")]
    replay: Option<std::path::PathBuf>,
    #[command(flatten)]
    live: live::LiveOptions,
    #[command(flatten)]
    runner: RunnerCli,
}

/// Run the tracker with the selected providers.
pub fn run() -> Result<()> {
    let mut options = TrackerOptions::parse();
    let graph_only = options.runner.graph_only();
    anyhow::ensure!(
        !graph_only || (options.record.is_none() && options.replay.is_none()),
        "recording and playback require execution"
    );
    let app = declare()?;
    #[cfg(not(feature = "live"))]
    if options.replay.is_some() {
        anyhow::bail!("Camera replay requires --features live.");
    }

    let _diagnostics = options.runner.start_tracing()?;
    let footage = options
        .replay
        .map(|path| {
            let reader = boomerang::replay::Mcap::open(path)?;
            footage::Footage::open(&app, reader, options.freshness_budget_ms)
        })
        .transpose()?;

    let compiled = if options.synthetic {
        app.synthetic(ScenarioConfig::interactive(options.delay_ms))?
            .compile()?
    } else {
        let cpu = options.live.cpu;
        // Validate the recording before loading Burn. Only bound reactors open devices.
        let Some(devices) = options.live.prepare(graph_only)? else {
            return Ok(());
        };
        let display = if options.headless {
            application::Display::Headless
        } else {
            application::Display::Viewer(devices.viewer)
        };
        if let Some(source) = &footage {
            source.describe(cpu);
            source.compile(&app, devices.detector, display)?
        } else {
            let config = LiveConfig::new(options.delay_ms, cpu);
            let mut deployment =
                app.live(config.scenario, devices.camera, devices.detector, display)?;
            if let Some(path) = options.record {
                deployment = deployment.record(config.capture(&app.streams, &path)?);
            }
            deployment.compile()?
        }
    };
    options
        .runner
        .dispatch_compiled(compiled, |runner, compiled| {
            let run = runner.run_compiled(compiled)?;
            if let Some(report) = run.recording_report() {
                println!("{report}");
            }
            if let Some(source) = footage {
                source.report(source.results(&run)?);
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
        #[arg(long, hide = true, conflicts_with = "synthetic")]
        pub(super) cpu: bool,
    }

    impl LiveOptions {
        pub fn prepare(self, _: bool) -> anyhow::Result<Option<crate::application::Devices>> {
            anyhow::bail!("This build supports --synthetic.\n{HELP}")
        }
    }
}
