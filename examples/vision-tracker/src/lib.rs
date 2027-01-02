//! Track people from a camera or replay recorded camera inputs.
mod application;
mod components;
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
use boomerang_util::runner::InputRunnerCli;
use clap::Parser;

#[derive(Parser)]
struct TrackerOptions {
    /// Run the keyboard-driven synthetic camera.
    #[arg(long, conflicts_with_all = ["record","replay"])]
    synthetic: bool,
    /// Start with extra inference latency. Press d to toggle it.
    #[arg(long, conflicts_with = "replay")]
    delay_ms: Option<u64>,
    /// Override the recording's freshness limit in milliseconds.
    #[arg(long, requires = "replay", value_parser = clap::value_parser!(u64).range(1..))]
    freshness_budget_ms: Option<u64>,
    /// Run live tracking, recording or replay without the Rerun viewer.
    #[arg(long, conflicts_with = "synthetic")]
    headless: bool,
    #[command(flatten)]
    live: live::LiveOptions,
    #[command(flatten)]
    runner: InputRunnerCli,
}

/// Run the tracker with the selected providers.
pub fn run() -> Result<()> {
    let options = TrackerOptions::parse();
    let app = declare()?;
    if options.synthetic {
        let config = ScenarioConfig::interactive(options.delay_ms);
        options.runner.runner.run(app.synthetic(config)?)?;
        return Ok(());
    }

    let isolated = options.runner.profile() == Some("tracker");
    anyhow::ensure!(
        !isolated
            || (!options.live.cpu && !options.headless && options.freshness_budget_ms.is_none()),
        "tracker replay uses the recorded configuration and no physical devices"
    );
    let config = LiveConfig::new(options.delay_ms, options.live.cpu);
    let inputs = app.inputs()?.resolve_config(move |original, effective| {
        if isolated {
            original.validate()?;
            println!("Recorded tracker settings {original:?}");
            Ok(())
        } else {
            effective.select(original, config.backend, options.freshness_budget_ms)
        }
    });
    let session = options
        .runner
        .prepare_profiles(app.profiles(inputs)?, config)?;
    let deployment = if session.isolated() {
        app.tracker(session.config().scenario)?
    } else {
        let Some(devices) = options.live.prepare(session.graph_only())? else {
            return Ok(());
        };
        let display = if options.headless {
            application::Display::Headless
        } else {
            application::Display::Viewer(devices.viewer)
        };
        app.live(
            session.config().scenario,
            devices.camera,
            devices.detector,
            display,
        )?
    };
    if let Some(run) = session.run(deployment)? {
        let tracker = run
            .state::<components::tracker::Tracker>("vision/tracker")
            .ok_or_else(|| anyhow::anyhow!("missing tracker state"))?;
        tracker.report();
    }
    Ok(())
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
            anyhow::bail!(
                "This build supports --synthetic and --replay FILE --profile tracker.\n{HELP}"
            )
        }
    }
}
