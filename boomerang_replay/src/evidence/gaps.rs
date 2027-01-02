//! Evidence of missing occurrences independent of event frequency.
use super::*;
use std::fmt;

/// An ordinal jump at one logical tag or a deficit against a completion count.
#[derive(Debug)]
pub struct EvidenceGap {
    /// Endpoint and observation direction.
    pub point: ObservationPoint,
    /// Full tag for an ordinal jump. A count deficit cannot establish a time.
    pub tag: Option<Tag>,
    /// Next expected ordinal or declared stream count.
    pub expected: u64,
    /// Encountered ordinal or observed stream count.
    pub observed: u64,
}

impl EvidenceGap {
    /// True for an input delivery and false for an output publication.
    pub fn is_delivery(&self) -> bool {
        matches!(self.point, ObservationPoint::Delivery(_))
    }
}

/// Inspection cannot certify an input with missing evidence.
#[derive(Debug)]
pub struct EvidenceGaps(pub Vec<EvidenceGap>);

impl fmt::Display for EvidenceGaps {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, gap) in self.0.iter().enumerate() {
            if i > 0 {
                writeln!(f)?;
            }
            write!(f, "evidence gap at {}", gap.point)?;
            match gap.tag {
                Some(tag) => write!(
                    f,
                    " at {tag}: expected ordinal {}, observed {}",
                    gap.expected, gap.observed
                )?,
                None => write!(
                    f,
                    ": expected {} occurrences, observed {}",
                    gap.expected, gap.observed
                )?,
            }
        }
        Ok(())
    }
}

impl std::error::Error for EvidenceGaps {}
