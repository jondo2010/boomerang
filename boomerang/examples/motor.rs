//! Run the homepage controller without a sensor or actuator.

// ANCHOR: controller
use boomerang::prelude::*;
use core::time::Duration;

#[derive(Reactor)]
#[interface(speed: Input<f32>, torque: Output<f32>)]
#[resources(tick: Timer = Timer::every(Duration::from_millis(1)))]
struct Motor {
    #[default(10.0)]
    speed: f32,
}

#[reactions]
impl Motor {
    #[reaction(speed, tick)]
    fn update(
        &mut self,
        speed: Option<&f32>,
        #[read(tick)] tick: Presence,
        mut torque: Out<f32>,
    ) -> ReactionResult {
        if let Some(value) = speed {
            self.speed = *value;
        }
        if tick.0 {
            torque.set(0.5 * (15.0 - self.speed))?;
        }
        Ok(())
    }
}
// ANCHOR_END: controller

fn main() -> anyhow::Result<()> {
    use boomerang_util::runner::Runner;

    let mut app = ApplicationBuilder::immediate("motor")?;
    app.component::<Motor>("controller", ())?;
    Runner::from_cli()
        .with_timeout(Duration::from_millis(3))
        .dispatch(app.finish()?, |_| Ok(()))
}
