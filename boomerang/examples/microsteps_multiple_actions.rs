//! Schedule the same logical action twice at logical time zero.
//!
//! The child receives three values at successive microsteps. Each value has its own tag.
//! This example follows [Microsteps.lf](https://github.com/lf-lang/lingua-franca/blob/master/test/Cpp/src/Microsteps.lf).

use boomerang::prelude::*;
use boomerang_util::runner::Runner;

/// The parent owns the timer and action. Only the child needs input ports.
#[derive(Default, Reactor)]
#[children(d: Destination)]
#[resources(start: Once = Once(0), repeat: Logical<u32>)]
struct MicrostepsMultipleActions;

#[reactions]
impl MicrostepsMultipleActions {
    /// The one-shot timer triggers this reaction at microstep zero.
    #[reaction(start)]
    fn first(&self, #[write(d.x)] mut x: Out<u32>, mut repeat: Schedule<u32>) -> ReactionResult {
        // A direct write reaches the child at the current tag.
        x.set(1)?;

        // Each call schedules a separate delivery without advancing logical time.
        repeat.now(2)?;
        repeat.now(3)?;
        Ok(())
    }

    /// Each delivery of `repeat` sends its payload to the child's second input.
    #[reaction]
    fn second(
        &self,
        #[trigger(repeat)] value: &u32,
        #[write(d.y)] mut y: Out<u32>,
    ) -> ReactionResult {
        y.set(*value)
    }
}

/// Record which input carried each value and when it arrived.
#[derive(Default, Reactor)]
#[interface(x: Input<u32>, y: Input<u32>)]
struct Destination {
    deliveries: Vec<(Tag, char, u32)>,
}

#[reactions]
impl Destination {
    /// Either input triggers this reaction. The other input is absent at that tag.
    #[reaction]
    fn receive(&mut self, tag: Tag, #[trigger(x)] x: Option<&u32>, #[trigger(y)] y: Option<&u32>) {
        assert!(tag.offset().is_zero());
        self.deliveries.push(match (x, y) {
            (Some(&n), None) => (tag, 'x', n),
            (None, Some(&n)) => (tag, 'y', n),
            _ => panic!("expected exactly one input"),
        });
    }
}

fn main() -> anyhow::Result<()> {
    let mut app = ApplicationBuilder::immediate("microsteps_multiple_actions")?;
    app.component::<MicrostepsMultipleActions>("main", ())?;
    Runner::from_cli().dispatch(app.finish()?, |run| {
        // Inspect the child's final state to see microsteps 0, 1 and 2.
        let child = run.state::<Destination>("main/d").expect("missing child");
        println!("Action deliveries: {:?}", child.deliveries);
        Ok(())
    })
}
