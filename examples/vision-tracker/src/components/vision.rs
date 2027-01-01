//! The fixed processing subsystem shared by all deployments.
use super::{controls::Controls, display::Visualization, tracker::Tracker};
use crate::interfaces::VisionPorts;
use crate::scenario::ScenarioConfig;
use boomerang::prelude::*;

#[derive(Resources)]
pub struct VisionChildren {
    controls: Child<Controls>,
    tracker: Child<Tracker>,
    display: Child<Visualization>,
}

pub struct VisionTracker;

impl Reactor for VisionTracker {
    type Interface = VisionPorts;
    type Resources = VisionChildren;
    type Config = ScenarioConfig;

    fn configure(config: &Self::Config) -> Result<VisionChildren, Error> {
        Ok(VisionChildren {
            controls: Child::new(*config)?,
            tracker: Child::new(*config)?,
            display: Child::new(())?,
        })
    }

    fn connections(
        ports: &ReactorPorts<Self>,
        children: &ReactorChildren<Self>,
    ) -> impl IntoIterator<Item = Connection> {
        [
            connect(&ports.command, &children.controls.command),
            connect(&ports.command, &children.tracker.command),
            connect(&children.controls.settings, &ports.settings),
            connect(&children.controls.settings, &children.display.settings),
            connect(&ports.frame, &children.tracker.frame),
            connect(&ports.reply, &children.tracker.reply),
            connect(&children.tracker.request, &ports.request),
            connect(&children.tracker.status, &children.display.status),
            connect(&children.display.update, &ports.update),
        ]
    }
}

#[reactions]
impl VisionTracker {
    #[init]
    fn new(_: ScenarioConfig) -> Self {
        Self
    }
}
