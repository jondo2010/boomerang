use boomerang::prelude::*;
use boomerang::runtime::Run;
use boomerang_util::runner::Runner;

#[derive(Interface, Default)]
struct Ports {
    x: Input<()>,
    y: Output<()>,
}

#[derive(Reactor)]
#[reactor(interface = Ports)]
struct A;
#[reactions]
impl A {
    #[init]
    fn new(_: ()) -> Self {
        Self
    }
    #[reaction(x)]
    fn forward(&self, #[write(y)] mut y: Out<()>) -> ReactionResult {
        y.set(())
    }
}

#[derive(Reactor)]
#[reactor(interface = Ports)]
struct B(bool);
#[reactions]
impl B {
    #[init]
    fn new(_: ()) -> Self {
        Self(false)
    }
    // Only startup writes y. The input reader creates no combinational cycle.
    #[reaction(startup)]
    fn start(&self, #[write(y)] mut y: Out<()>) -> ReactionResult {
        y.set(())
    }
    #[reaction(x)]
    fn receive(&mut self) {
        assert!(!self.0);
        self.0 = true;
    }
}

fn execute(runner: Runner) -> anyhow::Result<Run> {
    let mut app = TopologyBuilder::new("cycle")?;
    let a = app.component::<A>("a", ())?;
    let b = app.component::<B>("b", ())?;
    app.connections([
        connect(&a.ports.y, &b.ports.x),
        connect(&b.ports.y, &a.ports.x),
    ])?;
    runner.run(app.finish()?)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli())?;
    println!("Feedback received: {:?}", run.state::<B>("b").unwrap().0);
    Ok(())
}
