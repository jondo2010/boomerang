// Check multiport capabilities on Outputs.
//
// Ported from LF https://github.com/lf-lang/lingua-franca/blob/master/test/C/src/concurrent/ThreadedMultiport.lf
use boomerang::prelude::*;
use boomerang::runtime::Run;
use boomerang_util::runner::Runner;

use std::time::Duration;

const WIDTH: usize = 4;
const ITERS: usize = 100_000;
#[derive(Interface, Default)]
struct SourcePorts {
    out: [Output<i32>; WIDTH],
}

#[derive(Resources)]
struct Start {
    tick: Once,
}

impl Default for Start {
    fn default() -> Self {
        Self {
            tick: Once(200_000_000),
        }
    }
}

#[derive(Reactor)]
#[reactor(interface = SourcePorts, resources = Start)]
struct Source(i32);
#[reactions]
impl Source {
    #[init]
    fn new(_: ()) -> Self {
        Self(0)
    }
    #[reaction(tick)]
    fn send(&mut self, #[write(out)] mut out: Outputs<i32>) -> ReactionResult {
        for i in 0..WIDTH {
            out.set(i, self.0)?;
        }
        self.0 += 1;
        Ok(())
    }
}

#[derive(Interface, Default)]
struct Ports {
    input: Input<i32>,
    out: Output<i32>,
}

#[derive(Reactor)]
#[reactor(interface = Ports)]
struct Computation;
#[reactions]
impl Computation {
    #[init]
    fn new(_: ()) -> Self {
        Self
    }
    #[reaction]
    fn compute(&self, input: &i32, mut out: Out<i32>) -> ReactionResult {
        let mut offset = 0;
        for _ in 0..ITERS {
            offset = std::hint::black_box(offset + 1);
        }
        out.set(input + offset)
    }
}

#[derive(Interface, Default)]
struct SinkPorts {
    input: [Input<i32>; WIDTH],
}

#[derive(Reactor)]
#[reactor(interface = SinkPorts)]
struct Destination(i32);
#[reactions]
impl Destination {
    #[init]
    fn new(_: ()) -> Self {
        Self(0)
    }
    #[reaction]
    fn receive(&mut self, #[trigger(input)] input: Inputs<i32>) {
        let sum = input.enumerate_present().map(|(_, x)| *x).sum::<i32>();
        assert_eq!(sum, (ITERS * WIDTH) as i32 + self.0);
        self.0 += WIDTH as i32;
    }
    #[reaction(shutdown)]
    fn report(&self) {
        println!("Accumulated value: {}", self.0);
    }
}

#[derive(Resources)]
struct Children {
    source: Child<Source>,
    workers: [Child<Computation>; WIDTH],
    destination: Child<Destination>,
}

struct Pipeline;

impl Reactor for Pipeline {
    type Config = ();
    type Interface = ();
    type Resources = Children;

    fn configure(_: &()) -> Result<Children, Error> {
        Ok(Children {
            source: Child::new(())?,
            workers: [
                Child::new(())?,
                Child::new(())?,
                Child::new(())?,
                Child::new(())?,
            ],
            destination: Child::new(())?,
        })
    }

    fn connections(
        _: &ReactorPorts<Self>,
        children: &ReactorChildren<Self>,
    ) -> impl IntoIterator<Item = Connection> {
        [
            connect(&children.source.out, &children.workers.input),
            connect(&children.workers.out, &children.destination.input),
        ]
    }
}

#[reactions]
impl Pipeline {
    #[init]
    fn new(_: ()) -> Self {
        Self
    }
}

fn execute(runner: Runner) -> anyhow::Result<Run> {
    let mut app = TopologyBuilder::new("threading_multiport")?;
    app.component::<Pipeline>("main", ())?;
    runner
        .with_timeout(Duration::from_secs(2))
        .run(app.finish()?)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli())?;
    println!("Application stopped with {:?}", run.terminal);
    Ok(())
}
