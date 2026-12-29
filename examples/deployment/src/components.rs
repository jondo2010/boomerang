//! The build script and each application use the same reactor declarations.
use boomerang::prelude::*;

/// Source publishes one value per timer release.
#[derive(Interface, Default)]
pub struct SourcePorts {
    /// Send the next sequence number.
    pub output: Output<u32>,
}

/// A periodic timer starts at logical time zero.
#[derive(Resources)]
pub struct Clock {
    /// Release the source every 250 milliseconds.
    #[default(Timer::every(core::time::Duration::from_millis(250)))]
    tick: Timer,
}

/// Publish five values while the receiver controls shutdown.
#[derive(Reactor)]
#[reactor(interface = SourcePorts, resources = Clock)]
pub struct Source {
    /// Value for the next publication.
    #[default(1)]
    pub(crate) next: u32,
}

#[reactions]
impl Source {
    /// Send at most five values.
    #[reaction(tick)]
    fn send(&mut self, mut output: Out<u32>) -> ReactionResult {
        // Shutdown can drain another timer after the fifth publication.
        if self.next <= 5 {
            output.set(self.next)?;
            self.next += 1;
        }
        Ok(())
    }
}

/// Sink reads one value at its delivery tag.
#[derive(Interface, Default)]
pub struct SinkPorts {
    /// Receive a sequence number from Source.
    pub input: Input<u32>,
}

/// Print each delivery and request shutdown after the fifth value.
#[derive(Default, Reactor)]
#[reactor(interface = SinkPorts)]
pub struct Sink;

#[reactions]
impl Sink {
    /// Report each delivery at its logical tag.
    #[reaction]
    #[effect]
    fn receive(&self, value: &u32, tag: Tag, stop: Stop) -> DirectOutcome {
        println!(
            "sink received {value} at {} ms:{}",
            tag.offset().as_millis(),
            tag.microstep()
        );
        if *value == 5 {
            stop.request().unwrap();
        }
        DirectOutcome::Committed
    }
}
