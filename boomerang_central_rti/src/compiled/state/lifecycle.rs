//! Startup and graceful stop for participants that initialize after admission.

use super::*;

/// Drain evidence for members with a compiled return path.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Feedback {
    /// Acyclic members wait for direct upstream shutdown.
    #[default]
    Acyclic,
    /// No current evidence excludes work below the cutoff.
    Open,
    /// A post-commit idle publication follows all outstanding deliveries.
    Idle,
    /// The RTI has excluded any further input around this cycle.
    Closed,
}

/// Global lifecycle. Ordinary grants remain independent between the two barriers.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Lifecycle {
    /// Existing clients use the membership and terminal idle exchanges only.
    Membership,
    /// Every connection must report initialized resources before execution.
    Initializing,
    /// Members advance under the existing safe horizon algorithm.
    Running,
    /// Each member can finish selected work until it reports its safe floor.
    Preparing {
        /// Shortest requested delay before the last snapshot arrives.
        delay_nanos: u64,
    },
    /// The exclusive boundary overrides all previously retained grants.
    Draining(#[doc = "Exclusive stop tag."] WireTag),
}

impl Lifecycle {
    /// Test the common cutoff independently of retained horizon coverage.
    pub(super) fn excludes(self, tag: WireTag) -> bool {
        matches!(self, Self::Draining(stop) if tag >= stop)
    }
}
