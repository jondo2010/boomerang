// Deliver a logical action after a delay.
use boomerang::prelude::*;
use boomerang::runtime::Run;
use boomerang_util::runner::Runner;

use std::time::Duration;

#[derive(Resources)]
struct Actions {
    act: Logical<i32>,
}

impl Default for Actions {
    fn default() -> Self {
        Self {
            act: Logical::new(100_000_000),
        }
    }
}

#[derive(Interface, Default)]
struct OutputsPort {
    out: Output<i32>,
}

#[derive(Reactor)]
#[reactor(interface = OutputsPort, resources = Actions)]
struct ActionValues(Vec<i32>);
#[reactions]
impl ActionValues {
    #[init]
    fn new(_: ()) -> Self {
        Self(vec![])
    }
    #[reaction(startup)]
    fn start(&self, mut act: Schedule<i32>) -> ReactionResult {
        act.now(100)?;
        act.after(50_000_000, -100)?;
        Ok(())
    }
    #[reaction]
    fn receive(
        &mut self,
        #[trigger(act)] value: &i32,
        tag: Tag,
        mut out: Out<i32>,
    ) -> ReactionResult {
        let (time, expected) = [(100, 100), (150, -100)][self.0.len()];
        assert_eq!(tag.offset(), Duration::from_millis(time));
        assert_eq!(*value, expected);
        self.0.push(*value);
        out.set(*value)
    }
}

#[derive(Interface, Default)]
struct InPort {
    input: Input<i32>,
}

#[derive(Reactor)]
#[reactor(interface = InPort)]
struct Listener(Vec<i32>);
#[reactions]
impl Listener {
    #[init]
    fn new(_: ()) -> Self {
        Self(vec![])
    }
    #[reaction]
    fn observe(&mut self, input: &i32) {
        self.0.push(*input);
    }
    #[reaction(shutdown)]
    fn report(&self) {
        println!("Action values: {:?}", self.0);
    }
}

fn execute(runner: Runner) -> anyhow::Result<Run> {
    let mut app = TopologyBuilder::new("action_values")?;
    let source = app.component::<ActionValues>("main", ())?;
    let listener = app.component::<Listener>("child", ())?;
    app.connect(&source.ports.out, &listener.ports.input)?;
    runner.run(app.finish()?)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli())?;
    println!("Application stopped with {:?}", run.terminal);
    Ok(())
}
