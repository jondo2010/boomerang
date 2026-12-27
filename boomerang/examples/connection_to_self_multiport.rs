// Connect two port banks on the same reactor.
use boomerang::prelude::*;
use boomerang::runtime::Run;
use boomerang_util::runner::Runner;

const WIDTH: usize = 4;
#[derive(Interface, Default)]
struct Ports {
    input: [Input<i32>; WIDTH],
    output: [Output<i32>; WIDTH],
}

#[derive(Reactor)]
#[reactor(interface = Ports, config = usize)]
struct Node {
    index: usize,
    received: bool,
}

#[reactions]
impl Node {
    #[init]
    fn new(index: usize) -> Self {
        Self {
            index,
            received: false,
        }
    }
    #[reaction(startup)]
    fn send(&self, #[write(output)] mut output: Outputs<i32>) -> ReactionResult {
        for i in 0..WIDTH {
            output.set(i, (self.index * WIDTH + i) as i32)?;
        }
        Ok(())
    }
    #[reaction]
    fn receive(&mut self, #[trigger(input)] input: Inputs<i32>) {
        assert!(!self.received);
        let values = input
            .enumerate_present()
            .map(|(i, v)| (i, *v))
            .collect::<Vec<_>>();
        assert_eq!(values.len(), WIDTH);
        for (i, v) in values {
            assert_eq!(v, (self.index * WIDTH + i) as i32);
        }
        self.received = true;
    }
    #[reaction(shutdown)]
    fn report(&self) {
        println!("Node {} received input: {}", self.index, self.received);
    }
}

const NODES: usize = 3;

#[derive(Resources)]
struct Members {
    nodes: [Child<Node>; NODES],
}

struct Loopback;

impl Reactor for Loopback {
    type Interface = ();
    type Config = ();
    type Resources = Members;

    fn configure(_: &()) -> Result<Members, Error> {
        Ok(Members {
            nodes: [Child::new(0)?, Child::new(1)?, Child::new(2)?],
        })
    }

    fn connections(
        _: &ReactorPorts<Self>,
        children: &ReactorChildren<Self>,
    ) -> impl IntoIterator<Item = Connection> {
        [connect(&children.nodes.output, &children.nodes.input)]
    }
}

#[reactions]
impl Loopback {
    #[init]
    fn new(_: ()) -> Self {
        Self
    }
}

fn execute(runner: Runner) -> anyhow::Result<Run> {
    let mut app = TopologyBuilder::new("connection_to_self_multiport")?;
    app.component::<Loopback>("main", ())?;
    runner.run(app.finish()?)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli())?;
    println!("Application stopped with {:?}", run.terminal);
    Ok(())
}
