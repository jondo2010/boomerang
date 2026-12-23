//! Share scheduler measurements with host observers through atomic counters.

use super::*;
use std::{
    sync::{
        atomic::{AtomicU64, AtomicU8, Ordering},
        Arc,
    },
    time::Instant,
};

/// Maximum attempts to read a coherent sample during concurrent updates.
const SNAPSHOT_ATTEMPTS: usize = 32;

/// Bounded atomic observation storage for one scheduler writer and concurrent samplers.
///
/// The state owns no transport or publication queue. Snapshot attempts use a
/// fixed retry budget, so sampling cannot block scheduler execution.
#[derive(Debug)]
pub struct ObservationState {
    /// Monotonic time origin for phase and progress timestamps.
    origin: Instant,
    /// An odd value means the single scheduler writer is changing snapshot fields.
    generation: AtomicU64,
    /// Encoded scheduler lifecycle state.
    lifecycle: AtomicU8,
    /// Encoded activity that currently accrues elapsed time.
    phase: AtomicU8,
    /// Nanoseconds from the observation origin to the current phase start.
    phase_started_ns: AtomicU64,
    /// Nanoseconds in completed reaction phases.
    reaction_elapsed_ns: AtomicU64,
    /// Nanoseconds in completed scheduler framework phases.
    framework_elapsed_ns: AtomicU64,
    /// Nanoseconds in completed waits for physical time.
    physical_wait_elapsed_ns: AtomicU64,
    /// Nanoseconds in completed waits for external events.
    external_wait_elapsed_ns: AtomicU64,
    /// Nanoseconds in completed waits for Federate coordination.
    coordination_wait_elapsed_ns: AtomicU64,
    /// Total scheduler tags processed.
    processed_tags: AtomicU64,
    /// Total enabled callbacks processed.
    processed_reactions: AtomicU64,
    /// Total asynchronous events handled.
    processed_events: AtomicU64,
    /// Total observations of present ports.
    set_ports: AtomicU64,
    /// Total action scheduling requests.
    scheduled_actions: AtomicU64,
    /// Configured event limit, with `u64::MAX` for an unlimited queue.
    event_queue_limit: AtomicU64,
    /// Latest number of queued events.
    event_queue_occupancy: AtomicU64,
    /// Latest number of event slots that storage reserves.
    event_queue_reserved_capacity: AtomicU64,
    /// Highest recorded queue occupancy.
    event_queue_peak_occupancy: AtomicU64,
    /// Tag completions that recorded logical progress.
    completed_logical_tags: AtomicU64,
    /// Nanoseconds from the observation origin to the last logical progress update.
    last_logical_progress_ns: AtomicU64,
}

/// Shared ownership of one scheduler-local observation source.
///
/// The handle may be cloned for samplers, but must be attached to exactly one
/// scheduler writer for its lifetime because gauges and lifecycle are source-local.
pub type ObservationHandle = Arc<ObservationState>;

impl ObservationState {
    /// Creates observation state whose monotonic timestamps are measured from `origin`.
    pub fn new(origin: Instant) -> Self {
        Self {
            origin,
            generation: AtomicU64::new(0),
            lifecycle: AtomicU8::new(SchedulerLifecycle::NotStarted as u8),
            phase: AtomicU8::new(SchedulerPhase::Idle as u8),
            phase_started_ns: AtomicU64::new(0),
            reaction_elapsed_ns: AtomicU64::new(0),
            framework_elapsed_ns: AtomicU64::new(0),
            physical_wait_elapsed_ns: AtomicU64::new(0),
            external_wait_elapsed_ns: AtomicU64::new(0),
            coordination_wait_elapsed_ns: AtomicU64::new(0),
            processed_tags: AtomicU64::new(0),
            processed_reactions: AtomicU64::new(0),
            processed_events: AtomicU64::new(0),
            set_ports: AtomicU64::new(0),
            scheduled_actions: AtomicU64::new(0),
            event_queue_limit: AtomicU64::new(u64::MAX),
            event_queue_occupancy: AtomicU64::new(0),
            event_queue_reserved_capacity: AtomicU64::new(0),
            event_queue_peak_occupancy: AtomicU64::new(0),
            completed_logical_tags: AtomicU64::new(0),
            last_logical_progress_ns: AtomicU64::new(u64::MAX),
        }
    }

    /// Transitions the scheduler to `phase` at `now`, closing the previous phase once.
    pub fn enter(&self, phase: SchedulerPhase, now: Instant) {
        let state = self;
        state.begin_update();
        let now_ns = elapsed_ns(state.origin, now);
        let previous = SchedulerPhase::from_u8(state.phase.load(Ordering::SeqCst));
        let started_ns = state.phase_started_ns.load(Ordering::SeqCst);
        add_elapsed(state, previous, now_ns.saturating_sub(started_ns));
        state.phase.store(phase as u8, Ordering::SeqCst);
        state.phase_started_ns.store(now_ns, Ordering::SeqCst);
        state.end_update();
    }

    /// Marks completion of successful scheduler startup.
    pub fn mark_running(&self) {
        self.begin_update();
        self.lifecycle
            .store(SchedulerLifecycle::Running as u8, Ordering::SeqCst);
        self.end_update();
    }

    /// Marks completion of normal scheduler shutdown finalization.
    pub fn mark_stopped(&self) {
        self.begin_update();
        self.lifecycle
            .store(SchedulerLifecycle::Stopped as u8, Ordering::SeqCst);
        self.end_update();
    }

    /// Marks scheduler termination through a runtime error path.
    pub fn mark_failed(&self) {
        self.begin_update();
        self.lifecycle
            .store(SchedulerLifecycle::Failed as u8, Ordering::SeqCst);
        self.end_update();
    }

    /// Records one completed scheduler tag and its corresponding logical progress.
    pub fn record_completed_tag(&self, now: Instant) {
        self.begin_update();
        saturating_add(&self.processed_tags, 1);
        saturating_add(&self.completed_logical_tags, 1);
        self.last_logical_progress_ns
            .store(elapsed_ns(self.origin, now), Ordering::SeqCst);
        self.end_update();
    }

    /// Records one completed scheduler tag.
    pub fn increment_processed_tags(&self) {
        self.begin_update();
        saturating_add(&self.processed_tags, 1);
        self.end_update();
    }

    /// Adds enabled reaction callbacks to the cumulative work counter.
    pub fn add_processed_reactions(&self, count: u64) {
        self.begin_update();
        saturating_add(&self.processed_reactions, count);
        self.end_update();
    }

    /// Records one handled asynchronous scheduler event.
    pub fn increment_processed_events(&self) {
        self.begin_update();
        saturating_add(&self.processed_events, 1);
        self.end_update();
    }

    /// Records one present-port observation.
    pub fn increment_set_ports(&self) {
        self.begin_update();
        saturating_add(&self.set_ports, 1);
        self.end_update();
    }

    /// Adds requested actions to the cumulative work counter.
    pub fn add_scheduled_actions(&self, count: u64) {
        self.begin_update();
        saturating_add(&self.scheduled_actions, count);
        self.end_update();
    }

    /// Set the configured event limit independently of the current reservation.
    pub fn set_event_limit(&self, limit: Option<usize>) {
        self.begin_update();
        self.event_queue_limit
            .store(limit.map_or(u64::MAX, |n| n as u64), Ordering::SeqCst);
        self.end_update();
    }
    /// Records the aggregate state of the scheduler's growable event queues.
    pub fn record_event_queue(&self, occupancy: u64, reserved_capacity: u64, peak_occupancy: u64) {
        self.begin_update();
        self.event_queue_occupancy
            .store(occupancy, Ordering::SeqCst);
        self.event_queue_reserved_capacity
            .store(reserved_capacity, Ordering::SeqCst);
        self.event_queue_peak_occupancy
            .fetch_max(peak_occupancy.max(occupancy), Ordering::SeqCst);
        self.end_update();
    }

    /// Captures closed phase totals plus the elapsed portion of the current phase.
    ///
    /// Returns `None` when scheduler updates prevent a coherent sample within
    /// the fixed retry budget. Callers may skip that sample and retry later.
    pub fn snapshot(&self, now: Instant) -> Option<ObservationSnapshot> {
        let state = self;
        for _ in 0..SNAPSHOT_ATTEMPTS {
            // Every access participating in the snapshot protocol is sequentially
            // consistent. This places both generation checks and every field access
            // in one total order, so an accepted even generation cannot contain
            // field values moved across either validation boundary on weak memory.
            let before = state.generation.load(Ordering::SeqCst);
            if !before.is_multiple_of(2) {
                std::hint::spin_loop();
                continue;
            }
            let phase = SchedulerPhase::from_u8(state.phase.load(Ordering::SeqCst));
            let started_ns = state.phase_started_ns.load(Ordering::SeqCst);
            let mut snapshot = ObservationSnapshot {
                lifecycle: SchedulerLifecycle::from_u8(state.lifecycle.load(Ordering::SeqCst)),
                current_phase: phase,
                current_phase_started_ns: started_ns,
                reaction_elapsed_ns: state.reaction_elapsed_ns.load(Ordering::SeqCst),
                framework_elapsed_ns: state.framework_elapsed_ns.load(Ordering::SeqCst),
                physical_wait_elapsed_ns: state.physical_wait_elapsed_ns.load(Ordering::SeqCst),
                external_wait_elapsed_ns: state.external_wait_elapsed_ns.load(Ordering::SeqCst),
                coordination_wait_elapsed_ns: state
                    .coordination_wait_elapsed_ns
                    .load(Ordering::SeqCst),
                processed_tags: state.processed_tags.load(Ordering::SeqCst),
                processed_reactions: state.processed_reactions.load(Ordering::SeqCst),
                processed_events: state.processed_events.load(Ordering::SeqCst),
                set_ports: state.set_ports.load(Ordering::SeqCst),
                scheduled_actions: state.scheduled_actions.load(Ordering::SeqCst),
                event_queue_occupancy: state.event_queue_occupancy.load(Ordering::SeqCst),
                event_queue_reserved_capacity: state
                    .event_queue_reserved_capacity
                    .load(Ordering::SeqCst),
                event_queue_enforced_limit: match state.event_queue_limit.load(Ordering::SeqCst) {
                    u64::MAX => None,
                    n => Some(n),
                },
                event_queue_peak_occupancy: state.event_queue_peak_occupancy.load(Ordering::SeqCst),
                completed_logical_tags: state.completed_logical_tags.load(Ordering::SeqCst),
                last_logical_progress_ns: match state
                    .last_logical_progress_ns
                    .load(Ordering::SeqCst)
                {
                    u64::MAX => None,
                    progress => Some(progress),
                },
            };
            add_snapshot_elapsed(
                &mut snapshot,
                phase,
                elapsed_ns(state.origin, now).saturating_sub(started_ns),
            );
            if state.generation.load(Ordering::SeqCst) == before {
                return Some(snapshot);
            }
        }
        None
    }

    /// Claims an odd generation so readers can detect an update.
    fn begin_update(&self) {
        loop {
            let generation = self.generation.load(Ordering::SeqCst);
            if !generation.is_multiple_of(2) {
                std::hint::spin_loop();
                continue;
            }
            if self
                .generation
                .compare_exchange_weak(
                    generation,
                    generation.wrapping_add(1),
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                )
                .is_ok()
            {
                return;
            }
        }
    }

    /// Publishes the completed update with an even generation.
    fn end_update(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
    }
}

/// Increments an atomic counter without wraparound.
fn saturating_add(counter: &AtomicU64, value: u64) {
    counter
        .try_update(Ordering::SeqCst, Ordering::SeqCst, |current| {
            Some(current.saturating_add(value))
        })
        .expect("saturating observation update always returns a value");
}

/// Returns elapsed nanoseconds clamped to the unsigned counter range.
fn elapsed_ns(origin: Instant, now: Instant) -> u64 {
    now.checked_duration_since(origin)
        .map(|duration| duration.as_nanos().try_into().unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Adds a completed non-idle interval to its shared phase counter.
fn add_elapsed(state: &ObservationState, phase: SchedulerPhase, elapsed_ns: u64) {
    let total = match phase {
        SchedulerPhase::Idle => return,
        SchedulerPhase::Reaction => &state.reaction_elapsed_ns,
        SchedulerPhase::Framework => &state.framework_elapsed_ns,
        SchedulerPhase::PhysicalWait => &state.physical_wait_elapsed_ns,
        SchedulerPhase::ExternalWait => &state.external_wait_elapsed_ns,
        SchedulerPhase::CoordinationWait => &state.coordination_wait_elapsed_ns,
    };
    saturating_add(total, elapsed_ns);
}

/// Adds the current non-idle interval to the sample without changing shared counters.
fn add_snapshot_elapsed(
    snapshot: &mut ObservationSnapshot,
    phase: SchedulerPhase,
    elapsed_ns: u64,
) {
    let total = match phase {
        SchedulerPhase::Idle => return,
        SchedulerPhase::Reaction => &mut snapshot.reaction_elapsed_ns,
        SchedulerPhase::Framework => &mut snapshot.framework_elapsed_ns,
        SchedulerPhase::PhysicalWait => &mut snapshot.physical_wait_elapsed_ns,
        SchedulerPhase::ExternalWait => &mut snapshot.external_wait_elapsed_ns,
        SchedulerPhase::CoordinationWait => &mut snapshot.coordination_wait_elapsed_ns,
    };
    *total = total.saturating_add(elapsed_ns);
}
