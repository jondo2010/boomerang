//! Optional single-writer scheduler accounting. No transport runs in a driver turn.
#[cfg(feature = "telemetry")]
use crate::storage::scheduler::EventQueue;
use crate::{
    sched::{effects::EffectPolicy, machine::Machine},
    storage::scheduler::SchedulerStorage,
};
#[cfg(feature = "telemetry")]
pub use boomerang_runtime_types::observation::{ObservationState, SchedulerLifecycle};

/// A disabled observer occupies no storage in constrained builds.
#[derive(Default)]
pub struct Observer(
    #[cfg(feature = "telemetry")]
    pub(crate)  Option<boomerang_runtime_types::observation::ObservationHandle>,
);

impl<S: SchedulerStorage, E: EffectPolicy> Machine<'_, S, E> {
    /// Attach a fresh observation source after validation and before execution.
    pub fn observe(&mut self, observer: Observer) {
        self.observer = observer;
        #[cfg(feature = "telemetry")]
        if let Some(state) = &self.observer.0 {
            let parts = self.storage.parts();
            state.set_event_limit(parts.events.enforced_limit());
            state.record_event_queue(
                parts.events.len() as u64,
                parts.events.reserved_capacity() as u64,
                parts.events.peak_occupancy() as u64,
            );
            state.mark_running();
            self.observer.framework();
        }
    }
}

/// Hosted phase timing and scheduler counters.
#[cfg(feature = "telemetry")]
mod hosted {
    use super::*;
    use crate::{error::ExecutionError, execution::driver::DriverStep, sched::machine::Terminal};
    use boomerang_runtime_types::observation::{ObservationHandle, SchedulerPhase};
    use std::time::Instant;
    impl From<ObservationHandle> for Observer {
        fn from(handle: ObservationHandle) -> Self {
            Self(Some(handle))
        }
    }
    impl Observer {
        /// Starts accounting for time in scheduler code.
        pub(crate) fn framework(&self) {
            if let Some(state) = &self.0 {
                state.enter(SchedulerPhase::Framework, Instant::now());
            }
        }
        /// Starts accounting for time in callback code.
        pub(crate) fn reaction(&self) {
            if let Some(state) = &self.0 {
                state.enter(SchedulerPhase::Reaction, Instant::now());
            }
        }
        /// Counts completed callbacks and resumes framework timing.
        pub(crate) fn completed(&self, count: u64) {
            if let Some(state) = &self.0 {
                self.framework();
                state.add_processed_reactions(count);
            }
        }
    }
    impl<S: SchedulerStorage, E: EffectPolicy> Machine<'_, S, E> {
        /// Records queue usage and any wait or lifecycle change after a driver step.
        pub(crate) fn observe_step(&mut self, result: &Result<DriverStep, ExecutionError>) {
            let Some(state) = &self.observer.0 else {
                return;
            };
            let parts = self.storage.parts();
            state.record_event_queue(
                parts.events.len() as u64,
                parts.events.reserved_capacity() as u64,
                parts.events.peak_occupancy() as u64,
            );
            match result {
                Ok(DriverStep::Continue) => (),
                Ok(DriverStep::Pending { wait, .. }) => state.enter(
                    if wait.physical_release.is_some() {
                        SchedulerPhase::PhysicalWait
                    } else {
                        SchedulerPhase::ExternalWait
                    },
                    Instant::now(),
                ),
                Ok(DriverStep::Terminal(Terminal::Failed(_))) | Err(_) => {
                    state.enter(SchedulerPhase::Idle, Instant::now());
                    state.mark_failed();
                }
                Ok(DriverStep::Terminal(_)) => {
                    state.enter(SchedulerPhase::Idle, Instant::now());
                    state.mark_stopped();
                }
            }
        }
    }
}
