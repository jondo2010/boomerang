//! The build script and each application use the same reactor declarations.
use boomerang::{prelude::*, topology::ComponentHandle, Application, ApplicationBuilder};
use core::time::Duration;

/// A periodic timer starts at logical time zero.
/// Publish five values while the receiver controls shutdown.
#[derive(Reactor)]
#[interface(
    /// Sends the next sequence number.
    output: Output<u32>,
)]
#[resources(
    /// Releases the source every 250 milliseconds.
    tick: Timer = Timer::every(Duration::from_millis(250))
)]
pub struct Source {
    /// Value for the next publication.
    #[default(1)]
    pub next: u32,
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
/// Print each delivery and request shutdown after the fifth value.
#[derive(Default, Reactor)]
#[interface(
    /// Receives a sequence number from Source.
    input: Input<u32>,
)]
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

/// The component handles and their reusable application.
pub type Assembly = (ComponentHandle<Source>, ComponentHandle<Sink>, Application);

/// Assemble application components and return their handles for deployment selection.
pub fn assemble() -> Result<Assembly, Box<dyn std::error::Error>> {
    let mut app = ApplicationBuilder::new("source-sink")?;
    let (source, sink) = declare(&mut app)?;
    Ok((source, sink, app.finish()?))
}

/// Declare the connected pair so larger applications can add components before placement.
pub fn declare(
    app: &mut ApplicationBuilder,
) -> Result<(ComponentHandle<Source>, ComponentHandle<Sink>), Box<dyn std::error::Error>> {
    let source = app.component::<Source>("source", ())?;
    let sink = app.component::<Sink>("sink", ())?;
    app.connections([connect(&source.ports.output, &sink.ports.input)])?;
    Ok((source, sink))
}
