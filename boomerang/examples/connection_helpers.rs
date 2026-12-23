use boomerang::prelude::*;
use boomerang::runtime::Run;
use boomerang_util::runner::Runner;

#[derive(Interface, Default)]
struct SourcePorts {
    y: Output<i32>,
}

#[derive(Reactor)]
#[reactor(interface = SourcePorts, config = i32)]
struct Source(i32);
#[reactions]
impl Source {
    #[init]
    fn new(value: i32) -> Self {
        Self(value)
    }
    #[reaction(startup)]
    fn publish(&self, #[write(y)] mut y: Out<i32>) -> ReactionResult {
        y.set(self.0)
    }
}

#[derive(Interface, Default)]
struct SinkPorts {
    input: [Input<i32>; 3],
}

#[derive(Reactor)]
#[reactor(interface = SinkPorts, config = i32)]
struct Sink {
    expected: i32,
    seen: bool,
}

#[reactions]
impl Sink {
    #[init]
    fn new(expected: i32) -> Self {
        Self {
            expected,
            seen: false,
        }
    }
    #[reaction]
    fn receive(&mut self, #[trigger(input)] input: Inputs<i32>) {
        assert_eq!(
            input
                .enumerate_present()
                .map(|(_, v)| *v)
                .collect::<Vec<_>>(),
            [self.expected; 3]
        );
        self.seen = true;
    }
    #[reaction(shutdown)]
    fn report(&self) {
        println!("Received input: {}", self.seen);
    }
}

fn broadcast(runner: Runner) -> anyhow::Result<Run> {
    let mut app = TopologyBuilder::new("broadcast")?;
    let source = app.component::<Source>("source", 7)?;
    let sink = app.component::<Sink>("sink", 7)?;
    for input in &sink.ports.input {
        app.connect(&source.ports.y, input)?;
    }
    runner.run(app.finish()?)
}

fn main() -> anyhow::Result<()> {
    let run = broadcast(Runner::from_cli())?;
    println!("Application stopped with {:?}", run.terminal);
    Ok(())
}
