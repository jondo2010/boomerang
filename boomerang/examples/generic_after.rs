// This tests generic port data as well as a delayed connection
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
trait Data: PortPayload + Send + Sync + Clone + Default + 'static {}
impl Data for u32 {}
#[derive(Interface, Default)]
struct Ports<T: Data> {
    input: Input<T>,
    out: Output<T>,
}

#[derive(Resources)]
struct Events<T: Data> {
    action: Logical<T>,
}
impl<T: Data> Default for Events<T> {
    fn default() -> Self {
        Self {
            action: Logical::new(50000000),
        }
    }
}

#[derive(Reactor)]
#[reactor(interface = Ports<T>, resources = Events<T>)]
struct Delay<T: Data>(std::marker::PhantomData<T>);
#[reactions]
impl<T: Data> Delay<T> {
    #[init]
    fn new(_: ()) -> Self {
        Self(std::marker::PhantomData)
    }
    #[reaction]
    fn queue(&mut self, #[trigger(input)] value: &T, mut action: Schedule<T>) -> ReactionResult {
        action.now(value.clone())?;
        Ok(())
    }
    #[reaction]
    fn deliver(&self, #[trigger(action)] value: &T, mut out: Out<T>) -> ReactionResult {
        out.set(value.clone())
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
    let mut app = TopologyBuilder::new("generic_after")?;
    let source = app.component::<Source>("source", ())?;
    let sink = app.component::<Sink>("sink", ())?;
    let delay = app.component::<Delay<u32>>("delay", ())?;
    app.connect(&source.ports.out, &delay.ports.input)?;
    app.connect_after(
        &delay.ports.out,
        &sink.ports.input,
        Duration::from_millis(50),
    )?;
    runner.run(app.finish()?)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli())?;
    println!("Application stopped with {:?}", run.terminal);
    Ok(())
}
