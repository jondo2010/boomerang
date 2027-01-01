//! # Reading a bank of input ports
//!
//! Read three active lanes in a single reaction.
//!
//! ## How it works
//!
//! One source writes to lanes 0, 2 and 10 of a twelve-port bank. The receiver enumerates only
//! the present inputs. Their values sum to 3.
//!
//! ## What to expect
//!
//! The receiver checks all three lane indices and their sum. It prints `Received input: true`
//! at shutdown.

// Aggregate activation must see all lanes from one startup.
use boomerang::prelude::*;
use boomerang_util::runner::Runner;

#[derive(Default, Interface)]
struct SourcePorts {
    out: [Output<i32>; 3],
}

#[derive(Default, Reactor)]
#[reactor(interface = SourcePorts)]
struct Source;
#[reactions]
impl Source {
    #[reaction(startup)]
    fn publish(&self, #[write(out)] mut out: Outputs<i32>) -> ReactionResult {
        for i in 0..3 {
            out.set(i, i as i32)?;
        }
        Ok(())
    }
}

#[derive(Default, Interface)]
struct SinkPorts {
    input: Bank<Input<i32>>,
}

struct Sink {
    seen: bool,
}

impl Reactor for Sink {
    type Config = usize;
    type Resources = ();
    type Interface = SinkPorts;
    fn configure(_: &usize) -> Result<(), Error> {
        Ok(())
    }
    fn interface(width: &usize) -> Result<SinkPorts, Error> {
        Ok(SinkPorts {
            input: Bank::new(*width, |_| Input::default()),
        })
    }
}

#[reactions]
impl Sink {
    #[init]
    fn new(_: usize) -> Self {
        Self { seen: false }
    }
    #[reaction]
    fn receive(&mut self, #[trigger(input)] input: Inputs<i32>) {
        assert!(!self.seen);
        assert_eq!(input.width(), 12);
        let values = input
            .enumerate_present()
            .map(|(i, x)| (i, *x))
            .collect::<Vec<_>>();
        assert_eq!(values, [(0, 0), (2, 1), (10, 2)]);
        assert_eq!(values.iter().map(|(_, x)| x).sum::<i32>(), 3);
        self.seen = true;
    }
    #[reaction(shutdown)]
    fn report(&self) {
        println!("Received input: {}", self.seen);
    }
}

fn main() -> anyhow::Result<()> {
    let mut app = ApplicationBuilder::immediate("port_bank_reaction")?;
    let source = app.component::<Source>("source", ())?;
    let sink = app.component::<Sink>("sink", 12)?;
    let inputs = [0, 2, 10].map(|i| &sink.ports.input[i]);
    app.connections([connect(&source.ports.out, &inputs)])?;
    Runner::from_cli().dispatch(app.finish()?, |run| {
        println!("Application stopped with {:?}", run.terminal);
        Ok(())
    })
}
