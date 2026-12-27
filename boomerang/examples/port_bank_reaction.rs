// Aggregate activation must see all lanes from one startup.
use boomerang::prelude::*;
use boomerang::runtime::Run;
use boomerang_util::runner::Runner;

#[derive(Default, Interface)]
struct SourcePorts {
    out: [Output<i32>; 3],
}

#[derive(Reactor)]
#[reactor(interface = SourcePorts)]
struct Source;
#[reactions]
impl Source {
    #[init]
    fn new(_: ()) -> Self {
        Self
    }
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

fn execute(runner: Runner) -> anyhow::Result<Run> {
    let mut app = TopologyBuilder::new("port_bank_reaction")?;
    let source = app.component::<Source>("source", ())?;
    let sink = app.component::<Sink>("sink", 12)?;
    let inputs = [0, 2, 10].map(|i| &sink.ports.input[i]);
    app.connections([connect(&source.ports.out, &inputs)])?;
    runner.run(app.finish()?)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli())?;
    println!("Application stopped with {:?}", run.terminal);
    Ok(())
}
