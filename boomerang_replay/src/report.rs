//! Structured evidence for one isolated execution.
use super::*;

/// How divergent publications affect recorded deliveries.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum FeedbackPolicy {
    /// Stop at the first divergent prerequisite.
    #[default]
    Strict,
    /// Continue with recorded values and retain invalidation boundaries.
    Validated,
    /// Supply deliveries without a feedback verification claim.
    OpenLoop,
}

/// Independent behavior for explicitly selected observations.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum OnDifference {
    /// Record the first difference on each selected stream.
    #[default]
    Report,
    /// Stop as soon as an explicit comparison differs.
    Stop,
}

/// What the completed replay prefix establishes at a delivery tag.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Validity {
    /// The tag lacks completed coverage or replay did not check feedback.
    Unchecked,
    /// The prerequisites agree through the necessary publication tags.
    Verified,
    /// A divergent publication can affect this delivery.
    Unverified,
}

/// Reason for leaving logical execution. Shutdown remains separate scheduler evidence.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReplayStop {
    /// Reached the reference horizon.
    Horizon,
    /// The application requested shutdown.
    Shutdown,
    /// An explicit limit cut playback short.
    Limit,
    /// A comparison or strict feedback check stopped dispatch.
    Verification,
    /// Execution failed. The caller retains the original error.
    Failure,
    /// Execution stopped without proof of coverage.
    Incomplete,
}

/// One owned diagnostic snapshot, independent of the reference history.
pub(super) type Value = Arc<dyn Any + Send + Sync>;

/// First divergent occurrence on one logical stream.
#[derive(Clone, Debug)]
pub struct Difference {
    /// Stable endpoint and direction.
    pub stream: ObservationPoint,
    /// Earliest tag where presence or payload differs.
    pub tag: Tag,
    /// One-based ordinal across the stream, including repeated tags.
    pub occurrence: usize,
    /// Original value at the divergent tag, if present.
    pub(super) expected: Option<Value>,
    /// Accepted value at the divergent tag, if present.
    pub(super) actual: Option<Value>,
    /// First differing byte in the canonical indexed payloads.
    pub(super) detail: Option<String>,
}

impl std::fmt::Display for Difference {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} at {}, occurrence {} differs",
            self.stream, self.tag, self.occurrence
        )?;
        if let Some(detail) = &self.detail {
            write!(f, " ({detail})")?;
        }
        Ok(())
    }
}

impl Difference {
    #[cfg(feature = "persistence")]
    /// Describe the first mismatch without printing complete captured payloads.
    pub(super) fn payload_detail(expected: Option<&[u8]>, actual: Option<&[u8]>) -> String {
        let offset = expected
            .unwrap_or_default()
            .iter()
            .zip(actual.unwrap_or_default())
            .take_while(|(a, b)| a == b)
            .count();
        let describe = |bytes: Option<&[u8]>| match bytes {
            None => "absent".to_owned(),
            Some(bytes) => match bytes.get(offset) {
                Some(byte) => format!("{byte:02x}"),
                None => "end of payload".to_owned(),
            },
        };
        format!(
            "encoded byte {offset}, expected {}, actual {}",
            describe(expected),
            describe(actual)
        )
    }

    /// Read expected and actual snapshots. None denotes absence at this tag.
    pub fn values<'a, T: 'static>(&'a self) -> Result<(Option<&'a T>, Option<&'a T>)> {
        let read = |value: &'a Value| {
            value
                .downcast_ref::<T>()
                .context("wrong difference payload")
        };
        Ok((
            self.expected.as_ref().map(read).transpose()?,
            self.actual.as_ref().map(read).transpose()?,
        ))
    }
}

/// The first possible influence of a divergence on a recorded delivery.
#[derive(Clone, Debug)]
pub struct Invalidation {
    /// First affected tag, inclusive.
    pub from: Tag,
    /// Publication responsible for the transition.
    pub cause: Difference,
}

/// Evidence retained independently of optional recording.
#[derive(Clone, Debug)]
pub struct ReplayReport {
    /// Effective feedback policy.
    pub policy: FeedbackPolicy,
    /// Reference boundary.
    pub horizon: Tag,
    /// True for an inclusive execution boundary. Scenarios exclude their horizon.
    pub inclusive: bool,
    /// Last fully completed tag. An interrupted callback cannot advance this field.
    pub last_completed: Option<Tag>,
    /// Why execution ended. None while validation is active.
    pub stop: Option<ReplayStop>,
    /// Strict feedback caused a stop.
    pub feedback_stop: bool,
    /// A selected comparison caused a stop, possibly together with strict feedback.
    pub comparison_stop: bool,
    /// Successful indexed publication comparisons, including silent streams.
    pub matched: BTreeMap<ObservationPoint, u64>,
    /// First typed difference per explicit comparison.
    pub differences: BTreeMap<ObservationPoint, Difference>,
    /// First feedback divergence per prerequisite publication.
    pub feedback_differences: BTreeMap<ObservationPoint, Difference>,
    /// Deliveries selected for isolated playback, including independent inputs.
    pub(super) deliveries: std::collections::BTreeSet<PortId>,
    /// Earliest influence per affected delivery.
    pub invalidations: BTreeMap<PortId, Invalidation>,
    /// Reference declaration for typed lookups.
    pub(super) owner: Arc<()>,
    /// Silent coverage proven before a proposed advancement, exclusive.
    pub(super) before: Option<Tag>,
}

impl ReplayReport {
    /// An earlier timeout is inclusive. A scenario horizon remains exclusive.
    pub fn verification_limit(
        &self,
        timeout: Option<std::time::Duration>,
    ) -> (std::ops::Bound<Tag>, ReplayStop) {
        use std::ops::Bound;
        match timeout.map(|t| Tag::new(t, 0)) {
            Some(tag) if tag < self.horizon => (Bound::Included(tag), ReplayStop::Limit),
            _ if self.inclusive => (Bound::Included(self.horizon), ReplayStop::Horizon),
            _ => (Bound::Excluded(self.horizon), ReplayStop::Horizon),
        }
    }

    /// Return the first mismatch using stable identity to break ties across streams.
    pub fn first_difference(&self) -> Option<&Difference> {
        self.differences
            .values()
            .chain(self.feedback_differences.values())
            .min_by(|a, b| (a.tag, &a.stream, a.occurrence).cmp(&(b.tag, &b.stream, b.occurrence)))
    }
    /// Return the first typed difference, or the feedback cause if no typed difference exists.
    pub fn difference<T>(&self, stream: &Stream<T>) -> Option<&Difference> {
        if !Arc::ptr_eq(&self.owner, &stream.owner) {
            return None;
        }
        self.differences
            .get(&stream.point)
            .or_else(|| self.feedback_differences.get(&stream.point))
    }
    /// Classify a recorded boundary delivery within the proven prefix.
    pub fn validity(&self, delivery: &PortId, tag: Tag) -> Validity {
        if !self.deliveries.contains(delivery)
            || self.policy == FeedbackPolicy::OpenLoop
            || tag > self.horizon
            || (!self.inclusive && tag == self.horizon)
            || !(self.last_completed.is_some_and(|last| tag <= last)
                || self.before.is_some_and(|next| tag < next))
        {
            return Validity::Unchecked;
        }
        if self
            .invalidations
            .get(delivery)
            .is_some_and(|i| i.from <= tag)
        {
            Validity::Unverified
        } else {
            Validity::Verified
        }
    }
}

impl std::fmt::Display for ReplayReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "partial {:?} replay (reference horizon {}, last completed tag {:?})",
            self.policy, self.horizon, self.last_completed
        )
    }
}
