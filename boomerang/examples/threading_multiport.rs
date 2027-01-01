//! A source sends one sample to four independent workers.
//! The destination checks all four results at the same logical tag.
//!
//! Adapted from [ThreadedMultiport.lf](https://github.com/lf-lang/lingua-franca/blob/master/test/C/src/concurrent/ThreadedMultiport.lf).

use std::time::Duration;

use boomerang::prelude::*;
use boomerang_util::runner::Runner;

const WIDTH: usize = 4;
const ITERS: usize = 100_000;

/// The one-shot timer fires 200 milliseconds after startup.
#[derive(Default, Reactor)]
#[interface(out: [Output<i32>; WIDTH])]
#[resources(tick: Once = Once(200_000_000))]
struct Source;

#[reactions]
impl Source {
    /// Each output connects to a different worker. All workers get the same value.
    #[reaction(tick)]
    fn send(&self, #[write(out)] mut out: Outputs<i32>) -> ReactionResult {
        for i in 0..WIDTH {
            out.set(i, 0)?;
        }
        Ok(())
    }
}

/// Each worker reads one input and writes one result.
#[derive(Default, Reactor)]
#[interface(input: Input<i32>, out: Output<i32>)]
struct Computation;

#[reactions]
impl Computation {
    #[reaction]
    fn compute(&self, input: &i32, mut out: Out<i32>) -> ReactionResult {
        // Keep the loop in optimized builds to give each worker some work.
        let mut offset = 0;
        for _ in 0..ITERS {
            offset = std::hint::black_box(offset + 1);
        }
        out.set(input + offset)
    }
}

/// The destination receives one result per worker in bank order.
#[derive(Default, Reactor)]
#[interface(input: [Input<i32>; WIDTH])]
struct Destination {
    /// Total number of results across all input ports.
    received: usize,
}

#[reactions]
impl Destination {
    /// The runtime collects the workers' outputs before this reaction runs.
    #[reaction]
    fn receive(&mut self, #[trigger(input)] input: Inputs<i32>) {
        let mut sum = 0;
        for (_, value) in input.enumerate_present() {
            sum += *value;
            self.received += 1;
        }
        assert_eq!(sum, (ITERS * WIDTH) as i32);
    }
}

/// Each connection pairs ports by index. Worker `i` connects source output `i`
/// to destination input `i` through its own computation.
#[derive(Default, Reactor)]
#[children(
    source: Source,
    workers: [Computation; WIDTH],
    destination: Destination,
)]
#[connections(
    connect(&children.source.out, &children.workers.input),
    connect(&children.workers.out, &children.destination.input),
)]
struct Pipeline;

#[reactions]
impl Pipeline {}

fn main() -> anyhow::Result<()> {
    // The pipeline owns the source, the worker bank and the destination.
    let mut app = ApplicationBuilder::immediate("threading_multiport")?;
    app.component::<Pipeline>("main", ())?;
    Runner::from_cli()
        .with_timeout(Duration::from_secs(2))
        .dispatch(app.finish()?, |run| {
            let destination = run
                .state::<Destination>("main/destination")
                .expect("missing destination");
            println!("Worker results received: {}", destination.received);
            Ok(())
        })
}
