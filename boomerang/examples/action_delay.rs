//! # Delayed actions
//!
//! Deliver a value after 100 ms of logical time.
//!
//! ## How it works
//!
//! The source publishes 1 at startup. A logical action delays delivery. The sink verifies the
//! value and its arrival time.
//!
//! ## What to expect
//!
//! The sink reports one delivery at 100 ms with microstep 0.

// Deliver a logical action after a delay.
use boomerang::prelude::*;
use boomerang_util::runner::Runner;
use std::time::Duration;

#[derive(Default, Interface)]
struct SourcePorts {
    out: Output<u32>,
}

#[derive(Default, Reactor)]
#[reactor(interface = SourcePorts)]
struct Source;
#[reactions]
impl Source {
    #[reaction(startup)]
    fn send(&self, mut out: Out<u32>) -> ReactionResult {
        out.set(1)
    }
}

#[derive(Interface, Default)]
struct Ports {
    input: Input<u32>,
    out: Output<u32>,
}

#[derive(Resources)]
struct Events {
    #[default(Logical::new(100_000_000))]
    action: Logical<()>,
}

#[derive(Default, Reactor)]
#[reactor(interface = Ports, resources = Events)]
struct Delay(u32);
#[reactions]
impl Delay {
    #[reaction]
    fn queue(&mut self, #[trigger(input)] value: &u32, mut action: Schedule<()>) -> ReactionResult {
        self.0 = *value;
        action.now(())?;
        Ok(())
    }
    #[reaction(action)]
    fn deliver(&self, mut out: Out<u32>) -> ReactionResult {
        out.set(self.0)
    }
}

#[derive(Interface, Default)]
struct SinkPorts {
    input: Input<u32>,
}

#[derive(Default, Reactor)]
#[reactor(interface = SinkPorts)]
struct Sink(Vec<Tag>);
#[reactions]
impl Sink {
    #[reaction]
    fn receive(&mut self, input: &u32, tag: Tag) {
        assert_eq!(*input, 1);
        assert_eq!(tag.offset(), Duration::from_millis(100));
        self.0.push(tag);
    }
    #[reaction(shutdown)]
    fn report(&self) {
        println!("Delivery tags: {:?}", self.0);
    }
}

fn main() -> anyhow::Result<()> {
    let mut app = ApplicationBuilder::immediate("action_delay")?;
    let source = app.component::<Source>("source", ())?;
    let sink = app.component::<Sink>("sink", ())?;
    let delay = app.component::<Delay>("delay", ())?;
    app.connections([
        connect(&source.ports.out, &delay.ports.input),
        connect(&delay.ports.out, &sink.ports.input),
    ])?;
    Runner::from_cli().dispatch(app.finish()?, |run| {
        println!("Application stopped with {:?}", run.terminal);
        Ok(())
    })
}
