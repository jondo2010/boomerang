//! Shared scheduler telemetry schema. Hosted writers use bounded atomic snapshots.
/// Atomic scheduler observations and bounded snapshot reads for hosted targets.
#[cfg(feature = "hosted-observation")]
mod state;
#[cfg(feature = "hosted-observation")]
pub use state::{ObservationHandle, ObservationState};
/// The scheduler activity currently being observed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[repr(u8)]
pub enum SchedulerPhase {
    /// The scheduler has no active operation to attribute.
    Idle = 0,
    /// User reaction callbacks are executing.
    Reaction = 1,
    /// Scheduler-managed work other than user callbacks is executing.
    Framework = 2,
    /// The scheduler is waiting for physical time.
    PhysicalWait = 3,
    /// The scheduler is waiting for an external asynchronous event.
    ExternalWait = 4,
    /// The scheduler is waiting for Federate coordination.
    CoordinationWait = 5,
}

#[cfg(feature = "hosted-observation")]
impl SchedulerPhase {
    /// Decodes the phase byte and maps unknown values to idle.
    pub(super) const fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Reaction,
            2 => Self::Framework,
            3 => Self::PhysicalWait,
            4 => Self::ExternalWait,
            5 => Self::CoordinationWait,
            _ => Self::Idle,
        }
    }
}

/// The scheduler lifecycle as observed independently of telemetry transport.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[repr(u8)]
pub enum SchedulerLifecycle {
    /// Scheduler startup has not begun.
    NotStarted = 0,
    /// Scheduler startup completed and execution may still be progressing logically.
    Running = 1,
    /// The scheduler completed normal shutdown finalization.
    Stopped = 2,
    /// The scheduler terminated through a runtime error path.
    Failed = 3,
}

#[cfg(feature = "hosted-observation")]
impl SchedulerLifecycle {
    /// Decodes the lifecycle byte and maps unknown values to the initial state.
    pub(super) const fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Running,
            2 => Self::Stopped,
            3 => Self::Failed,
            _ => Self::NotStarted,
        }
    }
}

/// A coherent point-in-time view of one scheduler's observations.
///
/// Elapsed times and cumulative work counters saturate at [`u64::MAX`]. Queue
/// gauges describe the instant sampled, while peak occupancy covers the period
/// for which queue observation has been enabled.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ObservationSnapshot {
    /// Lifecycle state reported by the scheduler, not packet delivery state.
    pub lifecycle: SchedulerLifecycle,
    /// Current scheduler phase, including a phase still in progress.
    pub current_phase: SchedulerPhase,
    /// Monotonic nanoseconds after the observation origin at which the current phase began.
    pub current_phase_started_ns: u64,
    /// Elapsed nanoseconds attributed to reaction callbacks.
    pub reaction_elapsed_ns: u64,
    /// Elapsed nanoseconds attributed to framework work.
    pub framework_elapsed_ns: u64,
    /// Elapsed nanoseconds spent waiting for physical time.
    pub physical_wait_elapsed_ns: u64,
    /// Elapsed nanoseconds spent waiting for external asynchronous input.
    pub external_wait_elapsed_ns: u64,
    /// Elapsed nanoseconds spent waiting for Federate coordination.
    pub coordination_wait_elapsed_ns: u64,
    /// Cumulative scheduler tag-processing steps.
    pub processed_tags: u64,
    /// Cumulative enabled reaction callbacks selected for invocation.
    pub processed_reactions: u64,
    /// Cumulative asynchronous scheduler events handled.
    pub processed_events: u64,
    /// Cumulative present-port observations.
    pub set_ports: u64,
    /// Cumulative actions requested by reaction outcomes.
    pub scheduled_actions: u64,
    /// Events currently retained across the scheduler's root and modal queues.
    pub event_queue_occupancy: u64,
    /// Slots currently reserved by those growable event queues, not a size limit.
    pub event_queue_reserved_capacity: u64,
    /// Runtime-enforced queue limit, or `None` for the current growable queues.
    pub event_queue_enforced_limit: Option<u64>,
    /// Largest aggregate event-queue occupancy seen while observation was enabled.
    pub event_queue_peak_occupancy: u64,
    /// Number of scheduler tags completed since observation began.
    pub completed_logical_tags: u64,
    /// Monotonic nanoseconds after the observation origin at which a tag last completed.
    pub last_logical_progress_ns: Option<u64>,
}
