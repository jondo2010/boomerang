//! Logical execution tags, progress bounds, and execution-scoped physical samples.
//!
//! An executable [`Tag`] contains an elapsed logical offset and a microstep.
//! The event queue orders tags lexicographically; zero-delay work advances the microstep at the same offset.
//! A positive delay advances the offset and resets the microstep to zero.
//! All successor arithmetic is checked, so a wrapped tag never enters the queue.
//!
//! A [`ProgressBound`] names an inclusive logical interval for a completion request, a proof candidate, or published evidence.
//! Constructing a bound does not establish finality.
//! At an equal offset, `ThroughTime` includes every microstep and orders after every `ThroughTag` value.
//! This distinction lets completion prove an entire time without inventing a last executable microstep.
//!
//! [`ClockSample`] carries elapsed physical time in an [`ExecutionEpoch`].
//! Timing and admission validate the epoch before comparing a sample with this execution's logical offsets.
//! Platform clocks supply these samples; this module contains no hosted clock implementation.
//!
//! Reactor action delays and timer periods operate on tag offsets; same-time reaction dataflow retains the current tag.
//! A scheduled zero-delay action advances a microstep instead of recursively invoking its target reaction.
//! A future simulation observer uses progress bounds to distinguish one tag from completion of every microstep at a communication time.
//! A clock sample is physical eligibility evidence, not a request to skip intervening model events or assert that interval complete.
pub use boomerang_runtime_types::time::Tag;
use core::{cmp::Ordering, time::Duration};

/// Identity shared by one execution's clock samples, tickets, payloads, and operation records.
///
/// The platform distinguishes live instances of the same compiled Enclave and all earlier runs.
/// Distinct compiled Enclaves can share an epoch for one deployment timeline.
/// Epoch checks reject stale identities before those runs can share time or ownership evidence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExecutionEpoch(
    #[doc = "Timeline identifier shared by execution-scoped handles and samples."] pub u64,
);

/// A platform clock observation associated with one execution.
///
/// Admission uses capture samples to assign native event tags.
/// Timing uses samples to check physical release and start deadlines; accepted elapsed values never regress.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockSample {
    /// Execution timeline.
    pub epoch: ExecutionEpoch,
    /// Elapsed time since the timeline origin.
    pub elapsed: Duration,
}

/// An inclusive logical interval used for completion requests, proof candidates, and published progress.
///
/// `ThroughTag` includes one tag and all earlier work.
/// `ThroughTime` includes every microstep at the given logical offset and orders after every tag-bound at that offset.
/// Constructing a bound does not establish finality; the machine first checks applicable obligations before it publishes progress.
/// This value never enters the executable event queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgressBound {
    /// Includes this tag and earlier tags.
    ThroughTag(#[doc = "Last included tag, with later microsteps excluded."] Tag),
    /// Includes every microstep at this time and earlier times.
    ThroughTime(#[doc = "Last included logical offset, with every microstep included."] Duration),
}

impl ProgressBound {
    /// Returns whether this bound covers an executable tag.
    pub fn covers(self, tag: Tag) -> bool {
        self >= Self::ThroughTag(tag)
    }
    /// Returns the logical offset of the bound.
    pub const fn offset(self) -> Duration {
        match self {
            Self::ThroughTag(t) => t.offset(),
            Self::ThroughTime(t) => t,
        }
    }
}

impl Ord for ProgressBound {
    /// Orders included instants and places a complete-time bound after every microstep at that offset.
    fn cmp(&self, other: &Self) -> Ordering {
        self.offset()
            .cmp(&other.offset())
            .then_with(|| match (*self, *other) {
                (Self::ThroughTag(a), Self::ThroughTag(b)) => a.cmp(&b),
                (Self::ThroughTime(_), Self::ThroughTag(_)) => Ordering::Greater,
                (Self::ThroughTag(_), Self::ThroughTime(_)) => Ordering::Less,
                _ => Ordering::Equal,
            })
    }
}

impl PartialOrd for ProgressBound {
    /// Returns the total progress-bound order as a partial comparison.
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[cfg(test)]
mod test;
