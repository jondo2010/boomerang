// Test data transport across hierarchy. Forward one gain output to two receivers.
use boomerang::prelude::*;
use boomerang::runtime::Run;
use boomerang_util::runner::Runner;

#[derive(Interface, Default)]
struct SourcePorts {
    out: Output<u32>,
}

#[derive(Resources)]
struct Start {
    t: Once,
}

impl Default for Start {
    fn default() -> Self {
        Self { t: Once(0) }
    }
}

#[derive(Reactor)]
#[reactor(interface = SourcePorts, resources = Start)]
struct Source;
#[reactions]
impl Source {
    #[init]
    fn new(_: ()) -> Self {
        Self
    }
    #[reaction(t)]
    fn publish(&self, mut out: Out<u32>) -> ReactionResult {
        out.set(1)
    }
}

#[derive(Interface, Default)]
struct GainPorts {
    inp: Input<u32>,
    out: Output<u32>,
}

#[derive(Reactor)]
#[reactor(interface = GainPorts, config = u32)]
struct Gain(u32);
#[reactions]
impl Gain {
    #[init]
    fn new(factor: u32) -> Self {
        Self(factor)
    }
    #[reaction]
    fn scale(&self, inp: &u32, mut out: Out<u32>) -> ReactionResult {
        out.set(inp * self.0)
    }
}

#[derive(Interface, Default)]
struct ContainerPorts {
    inp: Input<u32>,
    out: Output<u32>,
    out2: Output<u32>,
}

#[derive(Resources)]
struct Inner {
    gain: Child<Gain>,
}

struct GainContainer;
impl Reactor for GainContainer {
    type Interface = ContainerPorts;
    type Resources = Inner;
    type Config = ();
    fn configure(_: &()) -> Result<Inner, Error> {
        Ok(Inner {
            gain: Child::new(2)?,
        })
    }
}

#[reactions]
impl GainContainer {
    #[init]
    fn new(_: ()) -> Self {
        Self
    }
}

#[derive(Interface, Default)]
struct PrintPorts {
    inp: Input<u32>,
}

#[derive(Reactor)]
#[reactor(interface = PrintPorts)]
struct Print(Vec<(u32, Tag)>);
#[reactions]
impl Print {
    #[init]
    fn new(_: ()) -> Self {
        Self(Vec::new())
    }
    #[reaction]
    fn receive(&mut self, inp: &u32, tag: Tag) {
        assert_eq!(*inp, 2);
        println!("Received {inp}");
        self.0.push((*inp, tag));
    }
}

#[derive(Resources)]
struct Children {
    source: Child<Source>,
    container: Child<GainContainer>,
    print: Child<Print>,
    print2: Child<Print>,
}

struct Hierarchy;
impl Reactor for Hierarchy {
    type Interface = ();
    type Config = ();
    type Resources = Children;
    fn configure(_: &()) -> Result<Children, Error> {
        Ok(Children {
            source: Child::new(())?,
            container: Child::new(())?,
            print: Child::new(())?,
            print2: Child::new(())?,
        })
    }
}

#[reactions]
impl Hierarchy {
    #[init]
    fn new(_: ()) -> Self {
        Self
    }
}

fn execute(runner: Runner) -> anyhow::Result<Run> {
    let mut app = TopologyBuilder::new("hierarchy")?;
    app.component::<Hierarchy>("main", ())?;
    let container = app.ports("main/container")?;
    let gain = app.ports("main/container/gain")?;
    let input = container.input::<u32>("inp")?;
    let output = container.output::<u32>("out")?;
    let output2 = container.output::<u32>("out2")?;
    let scaled = gain.output::<u32>("out")?;
    let gain_input = gain.input("inp")?;
    app.forward_input(&input, &gain_input)?;
    app.forward_output(&scaled, &output)?;
    app.forward_output(&scaled, &output2)?;
    app.connect(&app.ports("main/source")?.output("out")?, &input)?;
    app.connect(&output, &app.ports("main/print")?.input("inp")?)?;
    app.connect(&output2, &app.ports("main/print2")?.input("inp")?)?;

    runner.run(app.finish()?)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli())?;
    println!("Application stopped with {:?}", run.terminal);
    Ok(())
}
