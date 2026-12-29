use boomerang::prelude::*;
use core::time::Duration;

#[derive(Interface, Default)]
struct Ports {
    speed: Input<f32>,
    torque: Output<f32>,
}

#[derive(Resources)]
struct Clock {
    #[default(Timer::every(Duration::from_millis(1)))]
    tick: Timer,
}

#[derive(Reactor)]
#[reactor(interface = Ports, resources = Clock)]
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
