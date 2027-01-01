//! # Hierarchical reactors
//!
//! Route one result through a container to two receivers.
//!
//! ## How it works
//!
//! The source sends 1 to `GainContainer`. Its `Gain` child doubles the value. Two output ports
//! expose the same result.
//!
//! ## What to expect
//!
//! Both receivers print `2` at the same logical tag as the original sample.

use boomerang::prelude::*;
use boomerang_util::runner::Runner;

/// The source publishes one sample at logical time zero.
#[derive(Default, Reactor)]
#[interface(out: Output<u32>)]
#[resources(start: Once = Once(0))]
struct Source;

#[reactions]
impl Source {
    /// The one-shot timer triggers this reaction. The only output supplies `out`.
    #[reaction(start)]
    fn publish(&self, mut out: Out<u32>) -> ReactionResult {
        out.set(1)
    }
}

/// Each gain stores the factor that its parent supplies.
#[derive(Reactor)]
#[reactor(config = u32)]
#[interface(inp: Input<u32>, out: Output<u32>)]
struct Gain {
    factor: u32,
}

#[reactions]
impl Gain {
    #[init]
    fn new(factor: u32) -> Self {
        Self { factor }
    }

    /// A value on `inp` triggers this reaction. The product keeps the input tag.
    #[reaction]
    fn scale(&self, inp: &u32, mut out: Out<u32>) -> ReactionResult {
        out.set(inp * self.factor)
    }
}

/// The container forwards its input to the child and exposes the product twice.
/// The connections do all the work, so the container needs no reaction methods.
#[derive(Default, Reactor)]
#[interface(inp: Input<u32>, out: Output<u32>, out2: Output<u32>)]
#[children(gain: Gain = 2)]
#[connections(
    connect(&ports.inp, &children.gain.inp),
    connect(&children.gain.out, &ports.out),
    connect(&children.gain.out, &ports.out2),
)]
struct GainContainer;

#[reactions]
impl GainContainer {}

/// Each receiver keeps its own record of the values and their logical tags.
#[derive(Default, Reactor)]
#[interface(inp: Input<u32>)]
struct Print {
    samples: Vec<(u32, Tag)>,
}

#[reactions]
impl Print {
    #[reaction]
    fn receive(&mut self, inp: &u32, tag: Tag) {
        assert_eq!(*inp, 2);
        println!("Received {inp} at {tag}");
        self.samples.push((*inp, tag));
    }
}

/// The parent connects only to the container's public ports.
/// It needs no knowledge of the gain inside the container.
#[derive(Default, Reactor)]
#[children(
    source: Source,
    container: GainContainer,
    print: Print,
    print2: Print,
)]
#[connections(
    connect(&children.source.out, &children.container.inp),
    connect(&children.container.out, &children.print.inp),
    connect(&children.container.out2, &children.print2.inp),
)]
struct Hierarchy;

#[reactions]
impl Hierarchy {}

fn main() -> anyhow::Result<()> {
    // The root declaration supplies all children and connections.
    let mut app = ApplicationBuilder::immediate("hierarchy")?;
    app.component::<Hierarchy>("main", ())?;
    Runner::from_cli().dispatch(app.finish()?, |run| {
        // Both receivers get the same value at the source's logical tag.
        for path in ["main/print", "main/print2"] {
            let receiver = run.state::<Print>(path).expect("missing receiver");
            assert_eq!(receiver.samples, [(2, Tag::ZERO)]);
        }
        Ok(())
    })
}
