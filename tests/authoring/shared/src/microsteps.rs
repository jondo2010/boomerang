//! Design case from boomerang/examples/microsteps.rs and
//! <https://github.com/lf-lang/lingua-franca/blob/master/test/Cpp/src/Microsteps.lf>.
use rx::prelude::*;

#[derive(Resources)]
pub struct Children {
    d: Child<Destination>,
    start: Once,
    repeat: Logical<()>,
}

pub struct Microsteps;
impl Reactor for Microsteps {
    type Config = ();
    type Interface = ();
    type Resources = Children;
    fn configure(_: &()) -> Result<Children, Error> {
        Ok(Children {
            d: Child::new(37)?,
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
pub struct Inputs {
    x: Input<u32>,
    y: Input<u32>,
    // Validate a collection on a single child independently of a bank of children.
    reserved: [Input<u32>; 2],
}

#[derive(Reactor)]
#[reactor(interface=Inputs, config=u32)]
pub struct Destination(Vec<(Tag, Option<u32>, Option<u32>)>);

#[reactions]
impl Destination {
    #[init]
    fn new(value: u32) -> Self {
        assert_eq!(value, 37);
        Self(Vec::new())
    }
    #[reaction]
    fn receive(&mut self, tag: Tag, #[trigger(x)] x: Option<&u32>, #[trigger(y)] y: Option<&u32>) {
        assert!(tag.offset().is_zero());
        assert_ne!(
            x.is_some(),
            y.is_some(),
            "expected exactly one input at {tag:?}"
        );
        self.0.push((tag, x.copied(), y.copied()));
    }
}

impl Destination {
    pub fn check(&self) {
        assert_eq!(
            self.0,
            [
                (Tag::ZERO, Some(1), None),
                (Tag::new(core::time::Duration::ZERO, 1), None, Some(1)),
            ]
        );
    }
}
