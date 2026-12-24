// Delay each doubled value by ten milliseconds of logical time.
use boomerang::prelude::*;
use boomerang::runtime::Run;
use boomerang_util::runner::Runner;
use std::time::Duration;

#[derive(Default, Interface)]
struct SourcePorts {
    out: Output<i32>,
}

#[derive(Resources)]
struct Clock {
    tick: Timer,
}

impl Default for Clock {
    fn default() -> Self {
        Self {
            tick: Timer::periodic(1_000_000_000),
        }
    }
}

#[derive(Reactor)]
#[reactor(interface = SourcePorts, resources = Clock)]
struct Source;
#[reactions]
impl Source {
    #[init]
    fn new(_: ()) -> Self {
        Self
    }
    #[reaction(tick)]
    fn send(&self, mut out: Out<i32>) -> ReactionResult {
        out.set(42)
    }
}

#[derive(Interface, Default)]
struct DoublerPorts {
    x: Input<i32>,
    y: Output<i32>,
}

#[derive(Reactor)]
#[reactor(interface = DoublerPorts)]
struct Doubler;
#[reactions]
impl Doubler {
    #[init]
    fn new(_: ()) -> Self {
        Self
    }
    #[reaction]
    fn double(&self, x: &i32, mut y: Out<i32>) -> ReactionResult {
        y.set(2 * x)
    }
}

#[derive(Interface, Default)]
struct SinkPorts {
    input: Input<i32>,
}

#[derive(Reactor)]
#[reactor(interface = SinkPorts)]
struct Sink(Vec<Tag>);
#[reactions]
impl Sink {
    #[init]
    fn new(_: ()) -> Self {
        Self(vec![])
    }
    #[reaction]
    fn receive(&mut self, input: &i32, tag: Tag) {
        assert_eq!(*input, 84);
        assert_eq!(
            tag.offset(),
            Duration::from_millis(10 + 1000 * self.0.len() as u64)
        );
        self.0.push(tag);
    }
    #[reaction(shutdown)]
    fn report(&self) {
        println!("Delivery tags: {:?}", self.0);
    }
}

fn execute(runner: Runner) -> anyhow::Result<Run> {
    let mut app = TopologyBuilder::new("after")?;
    let source = app.component::<Source>("source", ())?;
    let sink = app.component::<Sink>("sink", ())?;
    let doubler = app.component::<Doubler>("doubler", ())?;
    app.connect(&source.ports.out, &doubler.ports.x)?;
    app.connect_after(
        &doubler.ports.y,
        &sink.ports.input,
        Duration::from_millis(10),
    )?;
    runner
        .with_timeout(Duration::from_secs(3))
        .run(app.finish()?)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli())?;
    println!("Application stopped with {:?}", run.terminal);
    Ok(())
}
