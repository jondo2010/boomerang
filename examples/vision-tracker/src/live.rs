//! Live device adapters and diagnostics.
mod capture;
mod detector;
mod viewer;

use crate::{
    inference,
    topology::{self, Run},
};
use anyhow::Result;
use boomerang_util::runner::RunnerCli;
use std::time::Instant;

#[derive(clap::Args)]
pub struct LiveOptions {
    /// Use Burn's CPU backend for live inference.
    #[arg(long, conflicts_with_all = ["scripted", "synthetic"])]
    cpu: bool,
    #[arg(long, hide = true)]
    camera_source: bool,
    #[arg(long, hide = true)]
    check_camera: bool,
    #[arg(long, hide = true)]
    check_model: bool,
}

impl LiveOptions {
    pub fn run(self, runner: RunnerCli, delay_ms: Option<u64>) -> Result<()> {
        let detector: inference::DetectorLoop = if runner.graph_only() {
            // Compilation needs the live reactor types, but never starts their workers.
            Box::new(|_, _, _| unreachable!("export cannot start the detector"))
        } else {
            if self.camera_source || self.check_camera {
                return capture::source(self.check_camera);
            }
            let detect = detector::load(self.cpu)?;
            if self.check_model {
                return Ok(());
            }
            inference::worker(detect)
        };
        let run = Run::Live {
            camera: Box::new(capture::open),
            detector,
            viewer: Box::new(viewer::open),
            start: Instant::now(),
            delay_ms,
        };
        runner.dispatch(topology::build(run)?, |_| Ok(()))
    }
}
