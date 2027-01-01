//! # Understanding microsteps
//!
//! Trigger a second reaction without advancing logical time.
//!
//! ## How it works
//!
//! An immediate action schedules work at the next microstep. Both arrivals have a logical
//! offset of zero. Their microstep numbers distinguish them.
//!
//! ## What to expect
//!
//! Only `X` is present at microstep 0. Only `Y` is present at microstep 1.

// Ported from <https://github.com/lf-lang/lingua-franca/blob/master/test/Cpp/src/Microsteps.lf>.
// An immediate action advances the microstep without advancing logical time.
use boomerang::prelude::*;
use boomerang_util::runner::Runner;

#[derive(Resources)]
struct Children {
    d: Child<Destination>,
    start: Once,
    repeat: Logical<()>,
}

#[derive(Default)]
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
pub(crate) struct Inputs {
    x: Input<u32>,
    y: Input<u32>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum InputName {
    X,
    Y,
}

#[derive(Default, Reactor)]
#[reactor(interface = Inputs)]
pub(crate) struct Destination(pub(crate) Vec<(Tag, InputName)>);

#[reactions]
impl Destination {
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

pub(crate) fn build() -> anyhow::Result<ConfiguredTopology> {
    let mut app = ApplicationBuilder::immediate("microsteps")?;
    app.component::<Microsteps>("main", ())?;
    app.finish()
}

fn main() -> anyhow::Result<()> {
    Runner::from_cli().dispatch(build()?, |run| {
        println!("Application stopped with {:?}", run.terminal);
        Ok(())
    })
}
