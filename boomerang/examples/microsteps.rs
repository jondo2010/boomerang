// Ported from <https://github.com/lf-lang/lingua-franca/blob/master/test/Cpp/src/Microsteps.lf>.
// An immediate action advances the microstep without advancing logical time.
use boomerang::prelude::*;
use boomerang::runtime::Run;
use boomerang_util::runner::Runner;

#[derive(Resources)]
struct Children {
    d: Child<Destination>,
    start: Once,
    repeat: Logical<()>,
}

struct Microsteps;
impl Reactor for Microsteps {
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
impl Microsteps {
    #[init]
    fn new(_: ()) -> Self {
        Self
    }
    #[reaction(start)]
    fn first(&self, #[write(d.x)] mut x: Out<u32>, mut repeat: Schedule<()>) -> ReactionResult {
        x.set(1)?;
        repeat.now(())?;
        Ok(())
    }
    #[reaction(repeat)]
    fn second(&self, #[write(d.y)] mut y: Out<u32>) -> ReactionResult {
        y.set(1)
    }
}

#[derive(Interface, Default)]
struct Inputs {
    x: Input<u32>,
    y: Input<u32>,
}

#[derive(Debug, PartialEq, Eq)]
enum InputName {
    X,
    Y,
}

#[derive(Reactor)]
#[reactor(interface = Inputs)]
struct Destination(Vec<(Tag, InputName)>);

#[reactions]
impl Destination {
    #[init]
    fn new(_: ()) -> Self {
        Self(Vec::new())
    }
    #[reaction]
    fn receive(&mut self, tag: Tag, #[trigger(x)] x: Option<&u32>, #[trigger(y)] y: Option<&u32>) {
        assert!(tag.offset().is_zero());
        let (input, value) = match (x, y) {
            (Some(value), None) => (InputName::X, value),
            (None, Some(value)) => (InputName::Y, value),
            _ => panic!("Expected exactly one input at {tag:?}"),
        };
        assert_eq!(*value, 1);
        println!("{input:?} is present at {tag:?}");
        self.0.push((tag, input));
    }
}

fn execute(runner: Runner) -> anyhow::Result<Run> {
    let mut app = TopologyBuilder::new("microsteps")?;
    app.component::<Microsteps>("main", ())?;
    runner.run(app.finish()?)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli())?;
    println!("Application stopped with {:?}", run.terminal);
    Ok(())
}
