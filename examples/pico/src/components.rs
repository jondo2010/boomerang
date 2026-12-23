//! Shared reactor declarations. The target supplies the GPIO binding.
use boomerang::prelude::*;

/// Connect the source to the LED.
#[derive(Default, Interface)]
pub struct SourcePorts {
    /// Requested GPIO level.
    pub output: Output<bool>,
}

/// Schedule the first update at the next microstep and subsequent updates each second.
#[derive(Resources)]
pub struct Clock {
    later: Logical<bool>,
    tick: Timer,
}
impl Default for Clock {
    fn default() -> Self {
        Self {
            later: Logical::new(0),
            tick: Timer::with_offset(1_000_000_000, 1_000_000_000),
        }
    }
}

/// Alternate the output level after the initial action.
#[derive(Reactor)]
#[reactor(interface = SourcePorts, resources = Clock)]
pub struct Source {
    high: bool,
}

#[reactions]
impl Source {
    #[init]
    pub fn new(_: ()) -> Self {
        Self { high: false }
    }

    #[reaction(startup)]
    fn start(&self, mut later: Schedule<bool>) -> ReactionResult {
        later.now(true)?;
        Ok(())
    }

    #[reaction]
    fn action(&mut self, #[trigger(later)] value: &bool, mut output: Out<bool>) -> ReactionResult {
        self.high = *value;
        output.set(self.high)
    }

    #[reaction(tick)]
    fn periodic(&mut self, mut output: Out<bool>) -> ReactionResult {
        self.high = !self.high;
        output.set(self.high)
    }
}

/// LED input.
#[derive(Default, Interface)]
pub struct SinkPorts {
    /// New level at the current tag.
    pub input: Input<bool>,
}

/// The board supplies the pin after deployment preflight.
#[derive(Reactor)]
#[reactor(interface = SinkPorts)]
pub struct Sink {
    led: crate::Led,
    updates_until_stop: u8,
}

#[cfg(target_os = "none")]
impl Sink {
    /// Bind the exclusive GPIO owner for six updates.
    pub fn bind(led: crate::Led) -> Self {
        Self {
            led,
            updates_until_stop: 6,
        }
    }
}

#[reactions]
impl Sink {
    #[init(fallible)]
    fn unbound(_: ()) -> Result<Self, boomerang::Error> {
        Err("the board must supply the LED state factory")
    }

    #[reaction]
    #[effect]
    fn receive(&mut self, input: &bool, stop: Stop) -> DirectOutcome {
        // Graceful stop can drain the next selected timer publication.
        if self.updates_until_stop == 0 {
            return DirectOutcome::Unchanged;
        }
        self.led.set(*input);
        self.updates_until_stop -= 1;
        if self.updates_until_stop == 0 {
            stop.request().unwrap();
        }
        DirectOutcome::Committed
    }
}
