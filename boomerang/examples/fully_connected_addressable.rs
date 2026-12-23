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

fn execute(runner: Runner) -> anyhow::Result<Run> {
    let mut app = TopologyBuilder::new("fully_connected_addressable")?;
    let nodes = (0..WIDTH)
        .map(|i| app.component::<Node>(&format!("node{i}"), i))
        .collect::<anyhow::Result<Vec<_>>>()?;
    let peers = (0..WIDTH)
        .map(|i| app.component::<Node>(&format!("peer{i}"), i))
        .collect::<anyhow::Result<Vec<_>>>()?;
    for (i, node) in nodes.iter().enumerate() {
        for (j, peer) in peers.iter().enumerate() {
            app.connect(&node.ports.output[j], &peer.ports.input[i])?;
            app.connect(&node.ports.output[j], &nodes[j].ports.input[i])?;
        }
    }
    runner.run(app.finish()?)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli())?;
    println!("Application stopped with {:?}", run.terminal);
    Ok(())
}
