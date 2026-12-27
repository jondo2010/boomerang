// In this pattern, each node can send direct messages to individual other nodes
//
// Ported from <https://github.com/lf-lang/lingua-franca/blob/master/test/Rust/src/multiport/FullyConnectedAddressable.lf>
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
        output.set((self.index + 1) % WIDTH, self.index as i32)?;
        Ok(())
    }
    #[reaction]
    fn receive(&mut self, #[trigger(input)] input: Inputs<i32>) {
        assert!(!self.received);
        let values = input
            .enumerate_present()
            .map(|(i, v)| (i, *v))
            .collect::<Vec<_>>();
        let previous = (self.index + WIDTH - 1) % WIDTH;
        assert_eq!(values, [(previous, previous as i32)]);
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
    peers: [Child<Node>; WIDTH],
}

fn node_bank() -> Result<[Child<Node>; WIDTH], Error> {
    Ok([
        Child::new(0)?,
        Child::new(1)?,
        Child::new(2)?,
        Child::new(3)?,
    ])
}

struct Network;

impl Reactor for Network {
    type Config = ();
    type Interface = ();
    type Resources = Children;

    fn configure(_: &()) -> Result<Children, Error> {
        Ok(Children {
            nodes: node_bank()?,
            peers: node_bank()?,
        })
    }

    fn connections(
        _: &ReactorPorts<Self>,
        children: &ReactorChildren<Self>,
    ) -> impl IntoIterator<Item = Connection> {
        // Output j of sender i arrives on input i of both receivers at index j.
        (0..WIDTH).flat_map(move |i| {
            (0..WIDTH).flat_map(move |j| {
                let out = &children.nodes[i].output[j];
                [
                    connect(out, &children.peers[j].input[i]),
                    connect(out, &children.nodes[j].input[i]),
                ]
            })
        })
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
    let mut app = TopologyBuilder::new("fully_connected_addressable")?;
    app.component::<Network>("main", ())?;
    runner.run(app.finish()?)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli())?;
    println!("Application stopped with {:?}", run.terminal);
    Ok(())
}
