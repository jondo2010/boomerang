//! Live device adapters and diagnostics.
mod capture;
mod detector;
mod viewer;

use crate::{components::inference, deployments::live::Devices};
use anyhow::Result;
use std::time::Instant;

#[derive(clap::Args)]
pub struct LiveOptions {
    /// Use Burn's CPU backend for live inference.
    #[arg(long, conflicts_with = "synthetic")]
    cpu: bool,
    #[arg(long, hide = true, conflicts_with_all = ["record", "replay"])]
    camera_source: bool,
    #[arg(long, hide = true, conflicts_with_all = ["record", "replay"])]
    check_camera: bool,
    #[arg(long, hide = true, conflicts_with_all = ["record", "replay"])]
    check_model: bool,
}

impl LiveOptions {
    pub fn prepare(self, graph_only: bool, delay_ms: Option<u64>) -> Result<Option<Devices>> {
        let detector: inference::DetectorLoop = if graph_only {
            // Compilation needs the live reactor types, but never starts their workers.
            Box::new(|_, _, _| unreachable!("export cannot start the detector"))
        } else {
            if self.camera_source || self.check_camera {
                capture::source(self.check_camera)?;
                return Ok(None);
            }
            let detect = detector::load(self.cpu)?;
            if self.check_model {
                return Ok(None);
            }
            inference::worker(detect)
        };
        Ok(Some(Devices {
            camera: Box::new(capture::open),
            detector,
            viewer: Box::new(viewer::open),
            start: Instant::now(),
            delay_ms,
        }))
    }
}
