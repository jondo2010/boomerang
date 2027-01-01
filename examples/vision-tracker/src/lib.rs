//! Vision tracker application and independent scenario authoring.
mod analysis;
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

pub use analysis::{compare_freshness, FreshnessReport, RunSummary, StatusDifference};
pub use application::declare;
pub use execution::Replay;
pub use messages::{Command, Frame, Status};
pub use policy::Phase;
pub use scenario::{FreshnessOverride, ScenarioConfig};
pub use synthetic::{scene, FRAME_PERIOD};

use anyhow::Result;
use boomerang_util::runner::RunnerCli;
use clap::Parser;

#[derive(Clone, Copy, clap::ValueEnum)]
enum Feedback {
    Strict,
    Validated,
    OpenLoop,
}

impl From<Feedback> for boomerang::FeedbackPolicy {
    fn from(policy: Feedback) -> Self {
        match policy {
            Feedback::Strict => Self::Strict,
            Feedback::Validated => Self::Validated,
            Feedback::OpenLoop => Self::OpenLoop,
        }
    }
}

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
    /// Save the delivered replies and feedback evidence for isolated replay.
    #[arg(long, requires = "record", conflicts_with = "profile", value_parser = ["tracker"])]
    capture_boundary: Option<String>,
    /// Replay the vision root alone and compare all tracker statuses.
    #[arg(long, requires = "replay", value_parser = ["tracker"])]
    profile: Option<String>,
    /// Select feedback verification for the profile (default strict).
    #[arg(long, requires = "profile", value_enum)]
    feedback: Option<Feedback>,
    /// Override the recording's freshness limit in milliseconds.
    #[arg(long, requires = "replay", value_parser = clap::value_parser!(u64).range(1..))]
    freshness_budget_ms: Option<u64>,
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
    let mut options = TrackerOptions::parse();
    if let Some(path) = options.replay {
        anyhow::ensure!(!options.runner.graph_only(), "replay requires execution");
        use deployments::replay::Mode;
        let _diagnostics = options.runner.start_tracing()?;
        let feedback = options.feedback.map(boomerang::FeedbackPolicy::from);
        let mode = if options.profile.is_some() {
            Mode::Isolated(feedback)
        } else if options.capture_boundary.is_some() {
            Mode::Reference
        } else {
            Mode::Ordinary
        };
        let mut replay = Replay::open(&path).inspect_err(|error| {
            tracing::debug!(target: "boomerang::replay", source = %path.display(), %error,
                profile = ?options.profile, policy = ?options.profile.as_ref().map(|_| feedback.unwrap_or_default()),
                "Cannot load replay source");
        })?;
        if let Some(ms) = options.freshness_budget_ms {
            replay = replay.with_freshness_budget(std::time::Duration::from_millis(ms))?;
        }
        return replay.execute(mode, Some(options.runner), options.record.as_deref());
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
