//! The marker timer coincides with the third Source publication.
use boomerang::prelude::*;

/// Marker output for a separate route.
#[derive(Interface, Default)]
pub struct MarkerPorts {
    /// Publish a sentinel.
    pub output: Output<u32>,
}

/// One marker at 500 ms.
#[derive(Resources)]
pub struct MarkerClock {
    /// Trigger the sentinel at 500 ms.
    tick: Once,
}

impl Default for MarkerClock {
    fn default() -> Self {
        Self {
            tick: Once(500_000_000),
        }
    }
}

/// Publish a sentinel on the second route.
#[derive(Reactor)]
#[reactor(interface = MarkerPorts, resources = MarkerClock)]
pub struct Marker;

#[reactions]
impl Marker {
    #[init]
    /// Construct the initial state.
    fn new(_: ()) -> Self {
        Self
    }

    #[reaction(tick)]
    /// Publish the sentinel.
    fn send(&self, mut output: Out<u32>) -> ReactionResult {
        output.set(42)
    }
}

/// Separate feedback endpoints.
#[derive(Interface, Default)]
pub struct RelayPorts {
    /// Previous count from the peer.
    pub input: Input<u32>,
    /// Count for the next round.
    pub output: Output<u32>,
}

/// Start the loop at time zero.
#[derive(Resources)]
pub struct RelayClock {
    /// Start before the first peer value arrives.
    start: Once,
}

impl Default for RelayClock {
    fn default() -> Self {
        Self { start: Once(0) }
    }
}

/// Exchange five values across a positive-delay cycle.
#[derive(Reactor)]
#[reactor(interface = RelayPorts, resources = RelayClock)]
pub struct Relay {
    /// Expected incoming sequence number.
    count: u32,
}

#[reactions]
impl Relay {
    #[init]
    /// Construct the initial state.
    fn new(_: ()) -> Self {
        Self { count: 0 }
    }

    #[reaction(start)]
    #[effect]
    /// Check the peer value and request shutdown after the fourth exchange.
    fn exchange(
        &mut self,
        #[trigger(input)] input: Option<&u32>,
        mut output: Out<u32>,
        tag: Tag,
        stop: Stop,
    ) -> DirectOutcome {
        let value = input.copied().unwrap_or(0);
        assert_eq!(value, self.count);
        assert_eq!(
            tag.offset(),
            core::time::Duration::from_millis(25 * u64::from(value))
        );
        self.count += 1;
        // The final send must drain even when the peer already requested stop.
        if value < 4 {
            output.set(self.count).unwrap();
        }
        if value == 3 {
            stop.request_after(if cfg!(feature = "delayed") {
                50_000_000
            } else {
                0
            })
            .unwrap();
        }
        DirectOutcome::Committed
    }
}
