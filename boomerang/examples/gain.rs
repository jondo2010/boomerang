//! # Passing data between reactors
//!
//! Send a value through a child reactor with a configurable gain.
//!
//! ## How it works
//!
//! The `Gain` reactor contains `Scale` and `Recorder`. The parent sends 1 to `Scale`, which
//! multiplies the sample by the configured factor of 2.
//!
//! ## What to expect
//!
//! `Recorder` records the product `2` at the same logical tag as the original sample.

use boomerang::prelude::*;
use boomerang_util::runner::Runner;

/// Configuration for the `Gain` reactor
struct Settings {
    sample: u32,
    factor: u32,
}

#[derive(Reactor)]
#[reactor(config = Settings)]
#[children(scale: Scale = config.factor, sink: Recorder)]
#[resources(start: Once = Once(0))]
#[connections(connect(&children.scale.output, &children.sink.input))]
struct Gain {
    /// Our internal state value
    sample: u32,
}

#[reactions]
impl Gain {
    #[init]
    fn new(config: Settings) -> Self {
        Self {
            sample: config.sample,
        }
    }

    /// This reaction is triggered by the `start` oneshot timer.
    /// This could also be done using the `startup` inherent trigger.
    #[reaction(start)]
    fn publish(&self, #[write(scale.input)] mut input: Out<u32>) -> ReactionResult {
        // Here we directly set the value of the child input port
        input.set(self.sample)
    }
}

/// The `Scale` reactor has an input and output port, and `factor` state.
#[derive(Reactor)]
#[reactor(config = u32)]
#[interface(input: Input<u32>, output: Output<u32>)]
struct Scale {
    factor: u32,
}

#[reactions]
impl Scale {
    #[init]
    fn new(factor: u32) -> Self {
        Self { factor }
    }

    /// This reaction is triggered by the `input` port.
    /// It sets the output port value scaled by the factor.
    #[reaction]
    fn multiply(&self, input: &u32, mut output: Out<u32>) -> ReactionResult {
        output.set(self.factor * input)
    }
}

#[derive(Default, Reactor)]
#[interface(input: Input<u32>)]
struct Recorder {
    samples: Vec<(u32, Tag)>,
}

#[reactions]
impl Recorder {
    #[reaction]
    fn record(&mut self, input: &u32, tag: Tag) {
        self.samples.push((*input, tag));
    }
}

fn main() -> anyhow::Result<()> {
    // Build the topology, and execute it until finish.
    let mut app = ApplicationBuilder::immediate("gain")?;
    let _gain = app.component::<Gain>(
        "main",
        Settings {
            sample: 1,
            factor: 2,
        },
    )?;
    Runner::from_cli().dispatch(app.finish()?, |run| {
        // Now, introspect the result. Pull the end state out of the `Recorder`.
        let sink = run
            .state::<Recorder>("main/sink")
            .expect("missing recorder");
        assert_eq!(sink.samples, [(2, Tag::ZERO)]);
        println!("Scaled values: {:?}", sink.samples);
        Ok(())
    })
}
