use boomerang::prelude::*;
use boomerang::runtime::Run;
use boomerang_util::runner::Runner;

const WIDTH: usize = 4;
#[derive(Interface, Default)]
struct Ports {
    input: [Input<i32>; WIDTH],
    output: Output<i32>,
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
    fn send(&self, #[write(output)] mut output: Out<i32>) -> ReactionResult {
        output.set(self.index as i32)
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
            assert_eq!(v, i as i32);
        }
        self.received = true;
    }
    #[reaction(shutdown)]
    fn report(&self) {
        println!("Node {} received input: {}", self.index, self.received);
    }
}

#[derive(Resources)]
struct Children {
    nodes: [Child<Node>; WIDTH],
}

struct Network;

impl Reactor for Network {
    type Config = ();
    type Interface = ();
    type Resources = Children;

    fn configure(_: &()) -> Result<Children, Error> {
        Ok(Children {
            nodes: [
                Child::new(0)?,
                Child::new(1)?,
                Child::new(2)?,
                Child::new(3)?,
            ],
        })
    }

    fn connections(
        _: &ReactorPorts<Self>,
        children: &ReactorChildren<Self>,
    ) -> impl IntoIterator<Item = Connection> {
        children
            .nodes
            .iter()
            .map(|node| connect(&children.nodes.output, &node.input))
    }
}

#[reactions]
impl Network {
    #[init]
    fn new(_: ()) -> Self {
        Self
    }
}

fn execute(runner: Runner) -> anyhow::Result<Run> {
    let mut app = TopologyBuilder::new("multiport_fully_connected")?;
    app.component::<Network>("main", ())?;
    runner.run(app.finish()?)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli())?;
    println!("Application stopped with {:?}", run.terminal);
    Ok(())
}
