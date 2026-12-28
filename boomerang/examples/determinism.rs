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
struct Ports {
    x: Input<i32>,
    y: Output<i32>,
}

#[derive(Reactor)]
#[reactor(interface = Ports)]
struct Pass;
#[reactions]
impl Pass {
    #[init]
    fn new(_: ()) -> Self {
        Self
    }
    #[reaction]
    fn forward(&self, x: &i32, #[write(y)] mut y: Out<i32>) -> ReactionResult {
        y.set(*x)
    }
}

#[derive(Interface, Default)]
struct InputsPair {
    x: Input<i32>,
    y: Input<i32>,
}

#[derive(Reactor)]
#[reactor(interface = InputsPair)]
struct Destination(Vec<i32>);
#[reactions]
impl Destination {
    #[init]
    fn new(_: ()) -> Self {
        Self(vec![])
    }
    #[reaction]
    fn receive(&mut self, #[trigger(x)] x: Option<&i32>, #[trigger(y)] y: Option<&i32>) {
        let sum = x.copied().unwrap_or_default() + y.copied().unwrap_or_default();
        assert_eq!(sum, 2);
        self.0.push(sum);
    }
}

fn execute(runner: Runner) -> anyhow::Result<Run> {
    let mut app = TopologyBuilder::new("determinism")?;
    let s = app.component::<Source>("s", 1)?;
    let p1 = app.component::<Pass>("p1", ())?;
    let p2 = app.component::<Pass>("p2", ())?;
    let d = app.component::<Destination>("d", ())?;
    app.connections([
        connect(&s.ports.y, &d.ports.y),
        connect(&s.ports.y, &p1.ports.x),
        connect(&p1.ports.y, &p2.ports.x),
        connect(&p2.ports.y, &d.ports.x),
    ])?;
    runner.run(app.finish()?)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli())?;
    println!(
        "Observed values: {:?}",
        run.state::<Destination>("d").unwrap().0
    );
    Ok(())
}
