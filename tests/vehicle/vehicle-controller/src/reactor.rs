//! Vehicle controller declaration shared with the topology compiler.
use boomerang::prelude::*;

/// Controller output to the sensor.
#[derive(Interface, Default)]
pub struct Ports {
    /// Command for the delayed route.
    pub command: Output<u32>,
}

/// Send one command at startup.
#[derive(Reactor)]
#[reactor(interface = Ports)]
pub struct Controller;

#[reactions]
impl Controller {
    /// Construct a stateless controller.
    #[init]
    fn new(_: ()) -> Self {
        Self
    }

    /// Send the command before the first logical delay.
    #[reaction(startup)]
    fn control(&self, mut command: Out<u32>) -> ReactionResult {
        command.set(42)
    }
}
