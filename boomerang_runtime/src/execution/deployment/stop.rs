//! Common stop selection for one Federate's local Enclaves under the producer lifecycle interlock.
//!
//! These snapshots establish a local common stop tag. They do not establish federation-wide stop authority.

use crate::time::Tag;
use core::time::Duration;

/// Reserved lifecycle instruction independent of ordinary payload capacity.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StopControl {
    /// Ordinary execution retains local scheduling authority.
    #[default]
    None,
    /// Members pause mutation after they report a safe stop snapshot.
    Gather {
        /// Apply this delay once after the maximum safe snapshot is known.
        delay: Duration,
        /// The decision originates from stable deployment-wide idle evidence.
        idle: bool,
    },
    /// Install this exact common tag without another delay.
    Selected {
        /// Checked common stop tag.
        tag: Tag,
        /// Select idle termination instead of explicit graceful termination.
        idle: bool,
    },
    /// Cancel further authored work through the existing local abort protocol.
    Abort,
}

/// Coordinator-owned stop progress; collection aggregates exist only before local tag selection.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum StopState {
    /// Fresh external producer acceptance remains open.
    None,
    /// Local members pause machine mutation after they report their safe stop snapshots.
    Gather {
        /// Delay applied once to the largest snapshot after every local member reports.
        delay: Duration,
        /// True when validated local idle evidence initiated collection.
        idle: bool,
        /// Number of local member rows with a retained safe stop snapshot.
        count: usize,
        /// Largest reported snapshot, or `None` before the first report.
        maximum: Option<Tag>,
    },
    /// Every local snapshot arrived; participants install this exact common tag.
    Selected {
        /// Checked local common stop tag, including the collection delay.
        tag: Tag,
        /// True when the selected tag completes local idle termination.
        idle: bool,
    },
    /// Abort dominates collection and any previously selected graceful stop.
    Abort,
}

impl StopState {
    /// Returns the participant command without exposing coordinator-owned collection aggregates.
    pub(super) fn instruction(self) -> StopControl {
        match self {
            Self::None => StopControl::None,
            Self::Gather { delay, idle, .. } => StopControl::Gather { delay, idle },
            Self::Selected { tag, idle } => StopControl::Selected { tag, idle },
            Self::Abort => StopControl::Abort,
        }
    }
}
