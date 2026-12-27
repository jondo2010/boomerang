// This tests actions with payloads by delaying an input by a fixed amount.
//
// Ported from <https://github.com/lf-lang/lingua-franca/blob/master/test/Cpp/src/DelayInt.lf>
use boomerang::prelude::*;
use boomerang::runtime::Run;
use boomerang_util::runner::Runner;
use std::time::Duration;

#[derive(Default, Interface)]
struct SourcePorts {
    out: Output<u32>,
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
    fn send(&self, mut out: Out<u32>) -> ReactionResult {
        out.set(42)
    }
}

#[derive(Interface, Default)]
struct Ports {
    input: Input<u32>,
    out: Output<u32>,
}

#[derive(Resources)]
struct Events {
    action: Logical<u32>,
}

impl Default for Events {
    fn default() -> Self {
        Self {
            action: Logical::new(100000000),
        }
    }
}

#[derive(Reactor)]
#[reactor(interface = Ports, resources = Events)]
struct Delay(());
#[reactions]
impl Delay {
    #[init]
    fn new(_: ()) -> Self {
        Self(())
    }
    #[reaction]
    fn queue(
        &mut self,
        #[trigger(input)] value: &u32,
        mut action: Schedule<u32>,
    ) -> ReactionResult {
        action.now(*value)?;
        Ok(())
    }
    #[reaction]
    fn deliver(&self, #[trigger(action)] value: &u32, mut out: Out<u32>) -> ReactionResult {
        out.set(*value)
    }
}

#[derive(Interface, Default)]
struct SinkPorts {
    input: Input<u32>,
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
    fn receive(&mut self, input: &u32, tag: Tag) {
        assert_eq!(*input, 42);
        assert_eq!(tag.offset(), Duration::from_millis(100));
        self.0.push(tag);
    }
    #[reaction(shutdown)]
    fn report(&self) {
        println!("Delivery tags: {:?}", self.0);
    }
}

fn execute(runner: Runner) -> anyhow::Result<Run> {
    let mut app = TopologyBuilder::new("delay_int")?;
    let source = app.component::<Source>("source", ())?;
    let sink = app.component::<Sink>("sink", ())?;
    let delay = app.component::<Delay>("delay", ())?;
    app.connections([
        connect(&source.ports.out, &delay.ports.input),
        connect(&delay.ports.out, &sink.ports.input),
    ])?;
    runner.run(app.finish()?)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli())?;
    println!("Application stopped with {:?}", run.terminal);
    Ok(())
}
