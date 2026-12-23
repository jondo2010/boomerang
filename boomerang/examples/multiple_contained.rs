// Test that a reaction can react to and send to multiple ports of a contained reactor.
use boomerang::prelude::*;
use boomerang::runtime::Run;
use boomerang_util::runner::Runner;

#[derive(Default, Interface)]
struct Ports {
    in1: Input<u32>,
    in2: Input<u32>,
    trigger: Output<u32>,
}

#[derive(Reactor)]
#[reactor(interface = Ports)]
struct Contained(Vec<(u32, Tag)>);
#[reactions]
impl Contained {
    #[init]
    fn new(_: ()) -> Self {
        Self(Vec::new())
    }
    #[reaction(startup)]
    fn publish(&self, mut trigger: Out<u32>) -> ReactionResult {
        trigger.set(42)
    }
    #[reaction]
    fn receive_first(&mut self, #[trigger(in1)] value: &u32, tag: Tag) {
        self.0.push((*value, tag));
    }
    #[reaction]
    fn receive_second(&mut self, #[trigger(in2)] value: &u32, tag: Tag) {
        self.0.push((*value, tag));
    }
}

#[derive(Resources)]
struct Children {
    c: Child<Contained>,
}

struct MultipleContained;
impl Reactor for MultipleContained {
    type Config = ();
    type Interface = ();
    type Resources = Children;
    fn configure(_: &()) -> Result<Children, Error> {
        Ok(Children { c: Child::new(())? })
    }
}

#[reactions]
impl MultipleContained {
    #[init]
    fn new(_: ()) -> Self {
        Self
    }
    #[reaction]
    fn relay(
        &self,
        #[trigger(c.trigger)] value: &u32,
        #[write(c.in1)] mut first: Out<u32>,
        #[write(c.in2)] mut second: Out<u32>,
    ) -> ReactionResult {
        first.set(*value)?;
        second.set(*value)
    }
}

fn execute(runner: Runner) -> anyhow::Result<Run> {
    let mut graph = TopologyBuilder::new("multiple_contained")?;
    graph.component::<MultipleContained>("main", ())?;
    runner.run(graph.finish()?)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli())?;
    println!(
        "Received values: {:?}",
        run.state::<Contained>("main/c").unwrap().0
    );
    Ok(())
}
