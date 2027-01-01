//! Live device adapters and diagnostics.
mod capture;
mod detector;
mod viewer;

use crate::{application::Devices, components::inference};
use anyhow::Result;

#[derive(clap::Args)]
pub struct LiveOptions {
    /// Use Burn's CPU backend for capture or replay.
    #[arg(long, conflicts_with = "synthetic")]
    pub(super) cpu: bool,
    #[arg(long, hide = true, conflicts_with_all = ["record", "replay"])]
    camera_source: bool,
    #[arg(long, hide = true, conflicts_with_all = ["record", "replay"])]
    check_camera: bool,
    #[arg(long, hide = true, conflicts_with_all = ["record", "replay"])]
    check_model: bool,
}

impl LiveOptions {
    pub fn prepare(self, graph_only: bool) -> Result<Option<Devices>> {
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
        }))
    }
}
