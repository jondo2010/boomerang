//! Shared declarations for the compiler and generated fanout callbacks.
use boomerang::prelude::*;

/// Number of values in the finite input sequence.
const SAMPLE_COUNT: u32 = 3;

/// Publish one sample to all workers.
#[derive(Default, Interface)]
pub struct Samples {
    /// Shared source port.
    pub sample: Output<u32>,
}

/// Timer for the source.
#[derive(Resources)]
pub struct Clock {
    /// One release per millisecond, starting at zero.
    tick: Timer,
}

impl Default for Clock {
    fn default() -> Self {
        Self {
            tick: Timer::periodic(1_000_000),
        }
    }
}

/// Next sample number.
#[derive(Reactor)]
#[reactor(interface = Samples, resources = Clock)]
pub struct Source(u32);

#[reactions]
impl Source {
    /// Start at one.
    #[init]
    fn new(_: ()) -> Self {
        Self(1)
    }

    /// Send one sample per release.
    #[reaction(tick)]
    fn send(&mut self, mut sample: Out<u32>) -> ReactionResult {
        if self.0 <= SAMPLE_COUNT {
            sample.set(self.0)?;
            self.0 += 1;
        }
        Ok(())
    }
}

/// Each worker has its own input and checksum output.
#[derive(Default, Interface)]
pub struct WorkerPorts {
    /// Current sample.
    pub input: Input<u32>,
    /// Updated checksum.
    pub output: Output<u32>,
}

/// Accumulated checksum for one independent lane.
#[derive(Reactor)]
#[reactor(interface = WorkerPorts)]
pub struct Computation(u32);

#[reactions]
impl Computation {
    /// Start each lane with an empty checksum.
    #[init]
    fn new(_: ()) -> Self {
        Self(0)
    }

    /// Mix the sample into the retained checksum.
    #[reaction]
    fn compute(&mut self, sample: &u32, mut output: Out<u32>) -> ReactionResult {
        #[cfg(test)]
        crate::tests::rendezvous(*sample);
        let mut checksum = self.0 ^ sample;
        for _ in 0..4096 {
            checksum ^= checksum << 13;
            checksum ^= checksum >> 17;
            checksum ^= checksum << 5;
        }
        self.0 = checksum;
        output.set(checksum)
    }
}

/// Each worker processes the same sample independently.
const WIDTH: usize = 4;

/// A single input fans out to one result per worker.
#[derive(Default, Interface)]
pub struct FanoutPorts {
    /// Sample for every lane.
    pub sample: Input<u32>,
    /// Checksums in worker order.
    pub results: [Output<u32>; WIDTH],
}

/// Independent state for each lane.
#[derive(Resources)]
pub struct Workers {
    /// Computation bank.
    lanes: [Child<Computation>; WIDTH],
}

/// Broadcast samples and expose the resulting checksums.
pub struct Fanout;

impl Reactor for Fanout {
    type Config = ();
    type Interface = FanoutPorts;
    type Resources = Workers;

    fn configure(_: &()) -> Result<Workers, Error> {
        Ok(Workers {
            lanes: [
                Child::new(())?,
                Child::new(())?,
                Child::new(())?,
                Child::new(())?,
            ],
        })
    }

    #[builder_only]
    fn connections(
        ports: &ReactorPorts<Self>,
        children: &ReactorChildren<Self>,
    ) -> impl IntoIterator<Item = Connection> {
        [
            broadcast(&ports.sample, &children.lanes.input),
            connect(&children.lanes.output, &ports.results),
        ]
    }
}

#[reactions]
impl Fanout {
    /// Each worker owns its checksum.
    #[init]
    fn new(_: ()) -> Self {
        Self
    }
}

/// Results for one sample.
#[derive(Default, Interface)]
pub struct Results {
    /// First lane.
    pub first: Input<u32>,
    /// Second lane.
    pub second: Input<u32>,
    /// Third lane.
    pub third: Input<u32>,
    /// Fourth lane.
    pub fourth: Input<u32>,
}

/// Count the samples that reached all four lanes.
#[derive(Reactor)]
#[reactor(interface = Results)]
pub struct Destination(u32);

#[reactions]
impl Destination {
    /// No results have arrived at startup.
    #[init]
    fn new(_: ()) -> Self {
        Self(0)
    }

    /// Print the sum at the original sample tag.
    #[reaction]
    #[effect]
    fn collect(
        &mut self,
        #[trigger(first)] first: Option<&u32>,
        #[trigger(second)] second: Option<&u32>,
        #[trigger(third)] third: Option<&u32>,
        #[trigger(fourth)] fourth: Option<&u32>,
        tag: Tag,
        stop: Stop,
    ) -> DirectOutcome {
        let sum = [first, second, third, fourth]
            .into_iter()
            .map(|value| u64::from(*value.expect("each lane publishes at the sample tag")))
            .sum::<u64>();
        println!(
            "checksum {sum} at {} ms:{}",
            tag.offset().as_millis(),
            tag.microstep()
        );
        self.0 += 1;
        if self.0 == SAMPLE_COUNT {
            stop.request().unwrap();
        }
        DirectOutcome::Committed
    }
}
