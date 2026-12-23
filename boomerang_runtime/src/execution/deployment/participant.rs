//! Local deployment commands around one Enclave's existing application driver.
//!
//! Protocol progress records which coordinator commands this participant applied.
//! The application machine retains canonical scheduler state and the exact installed stop tag.

use super::{
    CoordinationAccess, CoordinationCommand, ExecutionPhase, FailureRecord, MemberIndex,
    StopControl,
};
use crate::{
    error::ExecutionError,
    execution::{
        application::{Application, IngressEnclave},
        driver::DriverStep,
        failure::{FailureSignal, WaitRegistration, WakeToken},
    },
    sched::{lifecycle::StopRequest, machine::WaitSet},
};

/// One local Enclave application under its Federate's shared deployment lifecycle authority.
///
/// The application owns its machine, gate, bindings, clock, and signal.
/// This wrapper consumes that instance without cloning its resources or adding another scheduler.
/// It checks the deployment startup barrier before local execution.
/// It forwards authored stop requests, reports safe stop snapshots, and installs the coordinator's common stop decision.
/// It also publishes local idle evidence and final machine classifications.
///
/// A platform constructs this owner after it initializes the actual application instance.
/// The platform continues to own worker creation, waiting, cleanup reporting, and verified exit.
/// Unchanged ordinary turns read the published revision without acquiring coordinator mutation access.
/// `A` supplies scheduler operations through [`IngressEnclave`].
/// `H` completes typed coordinator commands through direct access or the platform transport.
pub struct Participant<A, H> {
    /// Sole contained application owner. Its machine retains canonical scheduler and local lifecycle state.
    application: A,
    /// Platform handle or borrow that completes typed deployment commands.
    access: H,
    /// Checked execution-local key for this application's row in `access`'s coordinator.
    member: MemberIndex,
    /// Last applied coordinator revision; `None` forces the first turn to read current decisions.
    ///
    /// The maximum value forces another read each turn, including retained first-failure evidence.
    revision: Option<u64>,
    /// Applied local deployment commands, independent of the machine's own lifecycle state.
    progress: Progress,
    /// Immutable copy of the deployment idle policy; false skips idle proofs and publication under `KeepAlive`.
    idle_enabled: bool,
    /// Last pending driver turn and its idle publication; retained while snapshot collection pauses machine mutation.
    ///
    /// `Continue` and `Terminal` clear this record.
    parked: Option<ParkedTurn>,
}

/// Acknowledged deployment commands, not a second application lifecycle.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Progress {
    /// No startup release or abort command has been applied.
    AwaitingStart,
    /// Startup released; the application retains ordinary scheduling authority.
    Running,
    /// Safe stop snapshot reported; machine mutation pauses until selection or abort.
    SnapshotReported,
    /// The machine retains the coordinator's exact selected stop tag.
    StopInstalled,
    /// Abort was requested; the existing driver still drains retained cleanup obligations.
    AbortInstalled,
}

/// Driver prerequisites retained across local stop collection.
struct ParkedTurn {
    /// Last driver wait; lifecycle waits register a fresh token around these same prerequisites.
    wait: WaitSet,
    /// This turn published idle evidence that requires withdrawal before further machine mutation.
    idle_published: bool,
}

impl<A: IngressEnclave, H: CoordinationAccess> Participant<A, H> {
    /// Checks member identity and epoch before delegating the application's local lifecycle authority.
    ///
    /// `member` belongs to `access`'s sealed execution-local domain.
    /// `application` retains its own machine, storage, bindings, gate, clock, and signal.
    pub fn new(mut application: A, member: MemberIndex, access: H) -> Result<Self, ExecutionError> {
        let view = access.coordinate(member, CoordinationCommand::Inspect)?;
        if view.enclave != application.enclave() || view.epoch != application.epoch() {
            return Err(ExecutionError::StaleIdentity);
        }
        let idle_enabled = view.idle_enabled;
        if let Some(failure) = view.failure {
            application.signal().latch(failure.error);
        }
        application.delegate_lifecycle();
        Ok(Self {
            application,
            access,
            member,
            revision: None,
            progress: Progress::AwaitingStart,
            idle_enabled,
            parked: None,
        })
    }

    /// Borrows the existing application for adapter clock, signal, binding, and retained-effect observations.
    pub fn application(&self) -> &A {
        &self.application
    }

    /// Returns application ownership for platform-controlled cleanup after participant execution ends.
    pub fn into_application(self) -> A {
        self.application
    }

    /// Submit a local observation to the coordinator.
    fn update(&self, command: CoordinationCommand) -> Result<(), ExecutionError> {
        self.access.coordinate(self.member, command)?;
        Ok(())
    }

    /// Keep the original wait prerequisites while execution pauses.
    fn lifecycle_wait(&self, observed: WakeToken) -> DriverStep {
        self.application.signal().take_wake();
        DriverStep::Pending {
            wait: self.parked.as_ref().map_or(
                WaitSet {
                    lifecycle: true,
                    ..WaitSet::default()
                },
                |parked| parked.wait,
            ),
            registration: self.application.signal().register(observed),
        }
    }

    /// Reads changed coordinator decisions, then applies them to the local application.
    fn refresh_control(&mut self) -> Result<(), ExecutionError> {
        let revision = self.access.revision();
        if Some(revision) == self.revision && revision != u64::MAX {
            return Ok(());
        }
        let view = self
            .access
            .coordinate(self.member, CoordinationCommand::Inspect)?;
        self.revision = Some(view.revision);
        let instruction = view.instruction;
        if let Some(failure) = view.failure {
            self.application.signal().latch(failure.error);
        }
        if !view.started && instruction != StopControl::Abort {
            return Ok(());
        }
        match instruction {
            StopControl::None => self.progress = Progress::Running,
            StopControl::Gather { .. } if self.progress != Progress::SnapshotReported => {
                let tag = self.application.safe_stop_tag()?;
                self.update(CoordinationCommand::Snapshot(tag))?;
                self.progress = Progress::SnapshotReported;
            }
            StopControl::Selected { tag, idle } if self.progress != Progress::StopInstalled => {
                self.application.install_stop_tag(tag, idle)?;
                self.progress = Progress::StopInstalled;
            }
            StopControl::Abort if self.progress != Progress::AbortInstalled => {
                // Failed or stopped machines reject another stop request.
                // The existing driver still drains their retained cleanup obligations.
                let _ = self.application.stop(StopRequest::Abort);
                self.progress = Progress::AbortInstalled;
            }
            _ => {}
        }
        Ok(())
    }

    /// Apply control decisions around one ingress-aware scheduler turn.
    fn turn(&mut self) -> Result<DriverStep, ExecutionError> {
        let observed = self.application.signal().token();
        if self
            .parked
            .as_ref()
            .is_some_and(|parked| parked.idle_published)
        {
            self.update(CoordinationCommand::WithdrawIdle)?;
            self.parked
                .as_mut()
                .expect("retained parked turn")
                .idle_published = false;
        }
        if let Some(request) = self.application.take_authored_stop() {
            self.update(CoordinationCommand::Stop(request))?;
        }
        self.refresh_control()?;
        if matches!(
            self.progress,
            Progress::AwaitingStart | Progress::SnapshotReported
        ) {
            return Ok(self.lifecycle_wait(observed));
        }
        let step = self.application.step_with_ingress()?;
        match &step {
            DriverStep::Pending { wait, .. } => {
                let mut parked = ParkedTurn {
                    wait: *wait,
                    idle_published: false,
                };
                if let Some(revision) = self
                    .idle_enabled
                    .then(|| self.application.idle_evidence())
                    .flatten()
                {
                    self.update(CoordinationCommand::Idle(revision))?;
                    parked.idle_published = true;
                }
                self.parked = Some(parked);
            }
            DriverStep::Terminal(terminal) => {
                self.parked = None;
                self.update(CoordinationCommand::Terminal(*terminal))?;
            }
            DriverStep::Continue => self.parked = None,
        }
        Ok(match step {
            DriverStep::Pending { wait, registration } => DriverStep::Pending {
                wait,
                registration: if self.application.signal().register(observed)
                    == WaitRegistration::Ready
                {
                    WaitRegistration::Ready
                } else {
                    registration
                },
            },
            other => other,
        })
    }
}

impl<A: IngressEnclave, H: CoordinationAccess> Application for Participant<A, H> {
    type Clock = A::Clock;
    type Signal = A::Signal;

    /// Applies changed deployment control, then executes at most one existing bounded application turn.
    ///
    /// Stop collection preserves the driver's registered prerequisites while local mutation remains paused.
    /// Published idle evidence is withdrawn before any subsequent local mutation.
    /// Final registration includes notifications that participant bookkeeping publishes after the driver's own registration.
    fn step(&mut self) -> Result<DriverStep, ExecutionError> {
        let result = self.turn();
        if let Err(error) = result {
            let view = self.access.coordinate(
                self.member,
                CoordinationCommand::Fail(FailureRecord {
                    member: Some(self.member),
                    operation: ExecutionPhase::Running,
                    error,
                }),
            )?;
            self.application
                .signal()
                .latch(view.failure.expect("retained failure").error);
        }
        result
    }

    fn stop(&mut self, request: StopRequest) -> Result<(), ExecutionError> {
        self.update(CoordinationCommand::Stop(request))
    }
    fn clock(&self) -> &Self::Clock {
        self.application.clock()
    }
    fn signal(&self) -> &Self::Signal {
        self.application.signal()
    }
}
