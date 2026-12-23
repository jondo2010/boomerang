//! Vehicle sensor declaration shared with the topology compiler.
use boomerang::prelude::*;

/// Sensor input from the controller.
#[derive(Interface, Default)]
pub struct Ports {
    /// Command after the network delay.
    pub command: Input<u32>,
}

/// Report one command and stop both participants.
#[derive(Reactor)]
#[reactor(interface = Ports)]
pub struct Sensor;

#[reactions]
impl Sensor {
    /// Construct a stateless sensor.
    #[init]
    fn new(_: ()) -> Self {
        Self
    }

    /// The failure scenario exits after delivery and before shutdown.
    #[reaction]
    #[effect]
    fn sample(&self, command: &u32, tag: Tag, stop: Stop) -> DirectOutcome {
        println!(
            "command {command} at {} ns:{}",
            tag.offset().as_nanos(),
            tag.microstep()
        );
        if std::env::args().any(|arg| arg == "--fail") {
            std::process::exit(42);
        }
        stop.request().unwrap();
        DirectOutcome::Committed
    }
}
