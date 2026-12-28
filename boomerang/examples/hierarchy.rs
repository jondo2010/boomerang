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

    fn connections(
        ports: &ReactorPorts<Self>,
        children: &ReactorChildren<Self>,
    ) -> impl IntoIterator<Item = Connection> {
        [
            connect(&ports.inp, &children.gain.inp),
            connect(&children.gain.out, &ports.out),
            connect(&children.gain.out, &ports.out2),
        ]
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
    type Resources = Children;
    type Config = ();

    fn configure(_: &()) -> Result<Children, Error> {
        Ok(Children {
            source: Child::new(())?,
            container: Child::new(())?,
            print: Child::new(())?,
            print2: Child::new(())?,
        })
    }

    fn connections(
        _: &ReactorPorts<Self>,
        children: &ReactorChildren<Self>,
    ) -> impl IntoIterator<Item = Connection> {
        [
            connect(&children.source.out, &children.container.inp),
            connect(&children.container.out, &children.print.inp),
            connect(&children.container.out2, &children.print2.inp),
        ]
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
    runner.run(app.finish()?)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli())?;
    println!("Application stopped with {:?}", run.terminal);
    Ok(())
}
