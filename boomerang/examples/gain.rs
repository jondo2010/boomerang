// Example in the Wiki. A parent writes directly to a child input.
use boomerang::prelude::*;
use boomerang::runtime::Run;
use boomerang_util::runner::Runner;

#[derive(Interface, Default)]
struct ScalePorts {
    x: Input<u32>,
    y: Output<u32>,
}

#[derive(Reactor)]
#[reactor(interface = ScalePorts, config = u32)]
struct Scale(u32);
#[reactions]
impl Scale {
    #[init]
    fn new(scale: u32) -> Self {
        Self(scale)
    }
    #[reaction]
    fn scale(&self, x: &u32, #[write(y)] mut y: Out<u32>) -> ReactionResult {
        y.set(self.0 * x)
    }
}

#[derive(Interface, Default)]
struct TestPorts {
    x: Input<u32>,
}

#[derive(Reactor)]
#[reactor(interface = TestPorts)]
struct Test(Vec<(u32, Tag)>);
#[reactions]
impl Test {
    #[init]
    fn new(_: ()) -> Self {
        Self(Vec::new())
    }
    #[reaction]
    fn receive(&mut self, x: &u32, tag: Tag) {
        assert_eq!(*x, 2);
        self.0.push((*x, tag));
    }
}

#[derive(Resources)]
struct Children {
    g: Child<Scale>,
    t: Child<Test>,
    tim: Once,
}

struct Gain;
impl Reactor for Gain {
    type Config = u32;
    type Resources = Children;
    type Interface = ();
    fn configure(scale: &u32) -> Result<Children, Error> {
        Ok(Children {
            g: Child::new(*scale)?,
            t: Child::new(())?,
            tim: Once(0),
        })
    }

    fn connections(
        _: &ReactorPorts<Self>,
        children: &ReactorChildren<Self>,
    ) -> impl IntoIterator<Item = Connection> {
        [connect(&children.g.y, &children.t.x)]
    }
}

#[reactions]
impl Gain {
    #[init]
    fn new(_: u32) -> Self {
        Self
    }
    #[reaction(tim)]
    fn publish(&self, #[write(g.x)] mut input: Out<u32>) -> ReactionResult {
        input.set(1)
    }
}

fn execute(runner: Runner) -> anyhow::Result<Run> {
    let mut app = TopologyBuilder::new("gain")?;
    app.component::<Gain>("main", 2)?;
    runner.run(app.finish()?)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli())?;
    println!(
        "Scaled values: {:?}",
        run.state::<Test>("main/t").unwrap().0
    );
    Ok(())
}
