//! The fixed processing subsystem shared by all deployments.
use super::{
    controls::{Controls, Delay},
    display::Visualization,
    tracker::{Clock, Tracker},
};
use crate::interfaces::VisionPorts;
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
    type Config = (Clock, Delay);

    fn configure((clock, delay): &Self::Config) -> Result<VisionChildren, Error> {
        Ok(VisionChildren {
            controls: Child::new(*delay)?,
            tracker: Child::new(*clock)?,
            display: Child::new(())?,
        })
    }

    fn connections(
        ports: &ReactorPorts<Self>,
        children: &ReactorChildren<Self>,
    ) -> impl IntoIterator<Item = Connection> {
        [
            connect(&ports.command, &children.controls.command),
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
    fn new(_: (Clock, Delay)) -> Self {
        Self
    }
}
