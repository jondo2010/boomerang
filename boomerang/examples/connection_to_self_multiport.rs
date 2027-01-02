//! Each of three nodes sends four values back to itself.
//! A single connection pairs the ports by node index and then by port index.

use boomerang::prelude::*;
use boomerang_util::runner::Runner;

const WIDTH: usize = 4;

/// Each node uses its position in the bank to generate a distinct range of values.
#[derive(Reactor)]
#[reactor(config = usize)]
#[interface(
    input: [Input<i32>; WIDTH],
    output: [Output<i32>; WIDTH]
)]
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

    /// At startup, node 0 sends 0..3, node 1 sends 4..7, and so on.
    #[reaction(startup)]
    fn send(&self, #[write(output)] mut output: Outputs<i32>) -> ReactionResult {
        for i in 0..WIDTH {
            output.set(i, (self.index * WIDTH + i) as i32)?;
        }
        Ok(())
    }

    /// All four inputs arrive at one tag, so this reaction runs once per node.
    #[reaction]
    fn receive(&mut self, #[trigger(input)] input: Inputs<i32>) {
        assert!(!self.received);
        // Preserve the port indices so the check also detects swapped connections.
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

/// The configuration array gives each node its index.
/// Output `j` of node `i` feeds input `j` of that same node.
#[derive(Default, Reactor)]
#[children(nodes: [Node; NODES] = [0, 1, 2])]
#[connections(connect(&children.nodes.output, &children.nodes.input))]
struct Loopback;

#[reactions]
impl Loopback {}

fn main() -> anyhow::Result<()> {
    // The parent creates the entire bank when the application adds it.
    let mut app = ApplicationBuilder::immediate("connection_to_self_multiport")?;
    app.component::<Loopback>("main", ())?;
    Runner::from_cli().dispatch(app.finish()?, |run| {
        // Use the bank index in the path to inspect each node separately.
        for i in 0..NODES {
            let node = run
                .state::<Node>(&format!("main/nodes[{i}]"))
                .expect("missing node");
            assert!(node.received);
        }
        Ok(())
    })
}
