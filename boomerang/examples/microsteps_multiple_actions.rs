// Test that scheduling the same logical action multiple times at the same logical
// time produces multiple events at increasing microsteps (no overwriting).
// Based on https://github.com/lf-lang/lingua-franca/blob/master/test/Cpp/src/Microsteps.lf

use boomerang::prelude::*;
use boomerang::runtime::Run;
use boomerang_util::runner::Runner;

#[derive(Resources)]
struct Children {
    d: Child<Destination>,
    start: Once,
    repeat: Logical<u32>,
}

struct MicrostepsMultipleActions;
impl Reactor for MicrostepsMultipleActions {
    type Config = ();
    type Interface = ();
    type Resources = Children;
    fn configure(_: &()) -> Result<Children, Error> {
        Ok(Children {
            d: Child::new(())?,
            start: Once(0),
            repeat: Logical::default(),
        })
    }
}

#[reactions]
impl MicrostepsMultipleActions {
    #[init]
    fn new(_: ()) -> Self {
        Self
    }
    #[reaction(start)]
    fn first(&self, #[write(d.x)] mut x: Out<u32>, mut repeat: Schedule<u32>) -> ReactionResult {
        x.set(1)?;
        repeat.now(2)?;
        repeat.now(3)?;
        Ok(())
    }
    #[reaction]
    fn second(
        &self,
        #[trigger(repeat)] value: &u32,
        #[write(d.y)] mut y: Out<u32>,
    ) -> ReactionResult {
        y.set(*value)
    }
}

#[derive(Interface, Default)]
struct Inputs {
    x: Input<u32>,
    y: Input<u32>,
}

#[derive(Reactor)]
#[reactor(interface = Inputs)]
struct Destination(Vec<(Tag, char, u32)>);
#[reactions]
impl Destination {
    #[init]
    fn new(_: ()) -> Self {
        Self(vec![])
    }
    #[reaction]
    fn receive(&mut self, tag: Tag, #[trigger(x)] x: Option<&u32>, #[trigger(y)] y: Option<&u32>) {
        assert!(tag.offset().is_zero());
        self.0.push(match (x, y) {
            (Some(&n), None) => (tag, 'x', n),
            (None, Some(&n)) => (tag, 'y', n),
            _ => panic!("expected exactly one input"),
        });
    }
}

fn execute(runner: Runner) -> anyhow::Result<Run> {
    let mut app = TopologyBuilder::new("microsteps_multiple_actions")?;
    app.component::<MicrostepsMultipleActions>("main", ())?;
    runner.run(app.finish()?)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli())?;
    println!(
        "Action deliveries: {:?}",
        run.state::<Destination>("main/d").unwrap().0
    );
    Ok(())
}
