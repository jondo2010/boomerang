//! The source sends three samples through four independent workers.
//! Each worker retains its own checksum across samples.
//! The destination combines all four checksums at the original sample tag.

use boomerang::prelude::*;

/// Number of values in the finite input sequence.
const SAMPLE_COUNT: u32 = 3;

/// The periodic timer fires at time zero and then once per millisecond.
#[derive(Reactor)]
#[interface(sample: Output<u32>)]
#[resources(tick: Timer = Timer::every(core::time::Duration::from_millis(1)))]
pub struct Source {
    /// The first sample has value 1.
    #[default(1)]
    next: u32,
}

#[reactions]
impl Source {
    /// Send one sample per release.
    #[reaction(tick)]
    fn send(&mut self, mut sample: Out<u32>) -> ReactionResult {
        if self.next <= SAMPLE_COUNT {
            sample.set(self.next)?;
            self.next += 1;
        }
        Ok(())
    }
}

/// Each worker has one input and one output. The reaction can infer both ports.
#[derive(Default, Reactor)]
#[interface(input: Input<u32>, output: Output<u32>)]
pub struct Computation {
    /// Checksum after the previous sample.
    checksum: u32,
}

#[reactions]
impl Computation {
    /// Mix the sample into the retained checksum.
    #[reaction]
    fn compute(&mut self, sample: &u32, mut output: Out<u32>) -> ReactionResult {
        #[cfg(test)]
        crate::tests::rendezvous(*sample);
        let mut checksum = self.checksum ^ sample;
        for _ in 0..4096 {
            checksum ^= checksum << 13;
            checksum ^= checksum >> 17;
            checksum ^= checksum << 5;
        }
        self.checksum = checksum;
        output.set(checksum)
    }
}

/// Each worker processes the same sample independently.
const WIDTH: usize = 4;

/// Broadcast the same input to every worker.
/// The second connection preserves worker order in the output bank.
#[derive(Default, Reactor)]
#[interface(sample: Input<u32>, results: [Output<u32>; WIDTH])]
#[children(lanes: [Computation; WIDTH])]
#[connections(
    broadcast(&ports.sample, &children.lanes.input),
    connect(&children.lanes.output, &ports.results),
)]
pub struct Fanout;

#[reactions]
impl Fanout {}

/// Each input receives the checksum from one worker.
#[derive(Default, Reactor)]
#[interface(
    first: Input<u32>,
    second: Input<u32>,
    third: Input<u32>,
    fourth: Input<u32>,
)]
pub struct Destination {
    /// Number of samples for which all workers returned a checksum.
    received: u32,
}

#[reactions]
impl Destination {
    /// Each trigger selects one of four inputs with the same payload type.
    /// The effect prints the sum after all four results arrive.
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
        self.received += 1;
        // Stop the periodic source after the last complete sample.
        if self.received == SAMPLE_COUNT {
            stop.request().unwrap();
        }
        DirectOutcome::Committed
    }
}
