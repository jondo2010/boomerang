//! Report changes in execution state without repeating an idle poll.
use super::{BatchSlot, EffectPolicy, ExecutionError, Machine, PortIndex, SchedulerStorage};
use crate::{
    diagnostics::{failure, Event},
    execution::driver::DriverStep,
};

/// A serialized work unit has no extra quota for a second selection.
/// Hold its decision until the admission gate releases its lock.
#[derive(Default)]
pub(super) enum Reporting {
    /// Exclusive execution can report immediately.
    #[default]
    Immediate,
    /// A gate protects the next selection.
    Gated,
    /// One serialized selection awaits release.
    Pending(Event),
}

impl<S: SchedulerStorage, E: EffectPolicy> Machine<'_, S, E> {
    /// Associate one decision with its schedule and execution epoch.
    pub(crate) fn record(&self, event: Event) {
        self.diagnostics.emit(
            self.image().enclave().enclave_id().as_str(),
            self.profile().epoch,
            event,
        );
    }

    /// Invocation and delivery prove that the machine resumed actual work.
    pub(super) fn record_selection(&mut self, event: Event) {
        if !matches!(self.diagnostic_gate, Reporting::Immediate) {
            self.diagnostic_gate = Reporting::Pending(event);
            return;
        }
        if self.diagnostic_wait.take().is_some() {
            self.record(Event::Lifecycle("resumed"));
        }
        self.record(event);
    }

    /// Report each wait transition and the first terminal result.
    pub(crate) fn record_step(&mut self, result: &Result<DriverStep, ExecutionError>) {
        if self.diagnostic_done {
            return;
        }
        match result {
            Ok(DriverStep::Pending { wait, registration }) => {
                if self.diagnostic_wait != Some((*wait, *registration)) {
                    self.diagnostic_wait = Some((*wait, *registration));
                    self.record(Event::Wait(*wait, *registration));
                }
            }
            Ok(DriverStep::Continue) => {}
            Ok(DriverStep::Terminal(end)) => {
                self.diagnostic_done = true;
                self.record(Event::Terminal(*end));
            }
            Err(error) => {
                self.diagnostic_done = true;
                self.record(Event::Failure(failure(self.failure.unwrap_or(*error))));
            }
        }
    }

    /// The active row retains its dispatch identity until publication finishes.
    pub(super) fn record_output(&self, slot: BatchSlot, port: PortIndex) {
        if let Some(row) = self.storage.invocation_values()[slot].active {
            self.record(Event::Publication {
                sequence: row.sequence,
                port,
                tag: self.invocation_tag(),
            });
        }
    }
}
