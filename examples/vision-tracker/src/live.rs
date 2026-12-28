//! Live device adapters and diagnostics.
mod capture;
mod detector;
mod viewer;

use crate::{
    inference,
    topology::{self, Run},
};
use anyhow::Result;
use boomerang_util::runner::Runner;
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
    pub fn run(self, runner: Runner, delay_ms: Option<u64>) -> Result<()> {
        if self.camera_source || self.check_camera {
            return capture::source(self.check_camera);
        }
        let detect = detector::load(self.cpu)?;
        if self.check_model {
            return Ok(());
        }
        let run = Run::Live {
            camera: Box::new(capture::open),
            detector: inference::worker(detect),
            viewer: Box::new(viewer::open),
            start: Instant::now(),
            delay_ms,
        };
        runner.run(topology::build(run)?)?;
        Ok(())
    }
}
