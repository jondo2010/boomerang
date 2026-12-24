//! Local Enclave membership and lifecycle decisions for one Federate.
//!
//! The coordinator releases prepared members after all report readiness.
//! It selects a common stop tag from member snapshots.
//! It tracks terminal results, cleanup and verified exits independently.
//!
//! The platform supplies exclusive access. Remote Federates require separate distributed protocol state.

use super::{
    protocol::{CoordinationCommand, CoordinationView},
    startup::{MemberStartup, Startup},
    stop::{StopControl, StopState},
    ExecutionPhase,
};
use crate::{
    error::ExecutionError,
    sched::{
        lifecycle::{IdlePolicy, StopRequest},
        machine::Terminal,
    },
    storage::TableStorage,
    time::{ExecutionEpoch, Tag},
};
use boomerang_runtime_types::image::EnclaveId;
use core::time::Duration;

/// Reports a member identity that the coordinator no longer recognizes.
fn stale_member() -> ExecutionError {
    ExecutionError::StaleIdentity
}

tinymap::key_type!(
    /// Dense execution-local member key assigned during checked deployment construction.
    ///
    /// This domain differs from compiled Enclave, reactor, and route domains.
    pub MemberIndex
);

/// Bounded first-failure identity shared by all platform adapters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FailureRecord {
    /// Reporting member, or `None` for a deployment-wide platform failure.
    pub member: Option<MemberIndex>,
    /// Operation that first reported the failure.
    pub operation: ExecutionPhase,
    /// Original portable error; native diagnostics remain adapter-owned.
    pub error: ExecutionError,
}

/// Deployment observation independent of worker ownership and native diagnostics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeploymentStatus {
    /// Startup, local termination, cleanup, or verified exit remains incomplete.
    Pending,
    /// First failure, retained before cleanup and execution-context exit finish.
    Failed(FailureRecord),
    /// Every member supplied terminal, cleanup, and verified-exit evidence.
    Succeeded,
}

/// Coordinator-owned reports for one selected local Enclave within a Federate.
///
/// The member's application owns its machine and resources; this row retains reports about that application.
/// Startup milestones survive cleanup and failure. They record completed work, not current resource ownership.
/// Stop snapshots and idle candidates describe separate coordination protocols.
/// Machine termination, successful cleanup, and verified context retirement remain independent facts.
/// For example, a cleanup failure permits verified retirement without a successful cleanup report.
pub struct MemberState {
    /// Compiled Enclave identity assigned to this execution-local membership row during setup.
    enclave: EnclaveId<'static>,
    /// Highest completed startup milestone; readiness includes successful preparation of the actual bounded resources.
    startup: MemberStartup,
    /// First safe stop tag reported during common-stop collection; retained after tag selection or abort.
    snapshot: Option<Tag>,
    /// Admission revision supporting the latest published idle candidate; withdrawn before local mutation resumes.
    ///
    /// This candidate alone establishes neither deployment-wide quiescence nor execution-context retirement.
    idle: Option<u64>,
    /// Actual final machine classification, or `None` when the application supplied no terminal report.
    terminal: Option<Terminal>,
    /// The platform reported successful application destruction without a cleanup failure.
    cleanup: bool,
    /// The owner verified execution-context exit or confirmed that no context was launched.
    ///
    /// This fact does not imply successful application cleanup.
    exited: bool,
}

impl MemberState {
    /// Creates an unprepared membership row for the selected stable Enclave identity.
    pub fn new(enclave: EnclaveId<'static>) -> Self {
        Self {
            enclave,
            startup: MemberStartup::Unprepared,
            snapshot: None,
            idle: None,
            terminal: None,
            cleanup: false,
            exited: false,
        }
    }
}

/// Startup, stop, idle, failure, and retirement decisions for local Enclaves within one Federate.
///
/// The caller supplies fresh [`MemberState`] rows in a fixed typed domain.
/// Hosted construction allocates that domain once; constrained construction uses inline or borrowed backing.
/// All mutations require exclusive access through the platform lifecycle interlock.
/// Each count equals the number of member rows with its corresponding report or cumulative milestone.
/// These cached aggregates avoid member scans during barrier checks, snapshot reports, and status reads.
/// Startup release remains permanent; a later failure changes the deployment result without erasing that release.
pub struct Coordinator<M> {
    /// Fixed typed member domain. Each row retains one selected Enclave's coordination reports.
    members: M,
    /// Execution timeline identity checked against every application when its participant is constructed.
    pub(super) epoch: ExecutionEpoch,
    /// Deployment-wide policy for automatic stop after validated quiescence.
    pub(super) idle_policy: IdlePolicy,
    /// Checked version of coordinator evidence and decisions, published by the adapter before wake notifications.
    ///
    /// The maximum value never wraps. Participants inspect retained failure state on every turn at that value.
    pub(super) revision: u64,
    /// Single retained first failure. Later failures cannot replace this record.
    failure: Option<FailureRecord>,
    /// Common-stop protocol, including snapshot aggregates only while collection remains active.
    stop: StopState,
    /// Launch progress and permanent startup-barrier release; launch completion does not assert launch success.
    startup: Startup,
    /// Number of member rows at the prepared or ready startup milestone.
    prepared: usize,
    /// Number of member rows at the ready startup milestone.
    ready: usize,
    /// Number of member rows with a published idle candidate; final validation waits for every member.
    idle_candidates: usize,
    /// Number of member rows with any final machine classification, including abort and failure.
    terminals: usize,
    /// Number of member rows with successful application cleanup reports.
    cleanups: usize,
    /// Number of member rows with owner-verified execution-context retirement.
    exits: usize,
}

impl<M: TableStorage<MemberIndex, MemberState>> Coordinator<M> {
    /// Validates fresh rows and unique stable identities before retaining the sealed member domain.
    ///
    /// `epoch` identifies the shared execution timeline. `idle` selects deployment-wide idle termination.
    /// Startup validation scans rows; ordinary revision and status reads do not.
    pub fn new(
        epoch: ExecutionEpoch,
        idle: IdlePolicy,
        members: M,
    ) -> Result<Self, ExecutionError> {
        let rows = members.view();
        for (key, row) in rows.iter() {
            if row.startup != MemberStartup::Unprepared
                || row.snapshot.is_some()
                || row.idle.is_some()
                || row.terminal.is_some()
                || row.cleanup
                || row.exited
                || rows
                    .iter()
                    .any(|(other, candidate)| other != key && candidate.enclave == row.enclave)
            {
                return Err(ExecutionError::StaleIdentity);
            }
        }
        Ok(Self {
            members,
            epoch,
            idle_policy: idle,
            revision: 0,
            failure: None,
            stop: StopState::None,
            startup: Startup::Launching,
            prepared: 0,
            ready: 0,
            idle_candidates: 0,
            terminals: 0,
            cleanups: 0,
            exits: 0,
        })
    }

    /// Resolves a stable identity once during participant or adapter construction.
    pub fn member(&self, enclave: EnclaveId<'static>) -> Option<MemberIndex> {
        self.members
            .view()
            .iter()
            .find_map(|(key, row)| (row.enclave == enclave).then_some(key))
    }

    /// Returns the checked stable identity for one execution-local key.
    pub fn enclave(&self, member: MemberIndex) -> Result<EnclaveId<'static>, ExecutionError> {
        self.members
            .view()
            .get(member)
            .map(|row| row.enclave)
            .ok_or_else(stale_member)
    }

    /// Returns the timeline shared by every participant.
    pub fn epoch(&self) -> ExecutionEpoch {
        self.epoch
    }

    /// Returns the retained first failure without deriving another cause.
    pub fn failure(&self) -> Option<FailureRecord> {
        self.failure
    }

    /// Returns whether lifecycle control rejects fresh external producer acceptance.
    pub fn external_closed(&self) -> bool {
        self.stop != StopState::None
    }

    /// Returns the control version published by the adapter before notifications.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Advances the control revision without wraparound.
    fn changed(&mut self) -> Result<(), ExecutionError> {
        self.revision = self
            .revision
            .checked_add(1)
            .ok_or(ExecutionError::GenerationExhausted)?;
        Ok(())
    }

    /// Retains the first failure and closes fresh acceptance without waiting for ordinary work capacity.
    ///
    /// Returns `true` only for the retained first cause.
    /// Failure publication remains available at an exhausted revision; observers must inspect that sticky maximum revision.
    pub fn fail(&mut self, failure: FailureRecord) -> bool {
        if self.failure.is_some() {
            return false;
        }
        self.failure = Some(failure);
        self.stop = StopState::Abort;
        if let Some(next) = self.revision.checked_add(1) {
            self.revision = next;
        }
        true
    }

    /// Applies `command` for the checked `member`, then returns its current decisions.
    ///
    /// The platform retains exclusive coordinator ownership throughout this operation.
    /// The platform also validates idle candidates under producer exclusion before it acknowledges an idle publication.
    pub fn coordinate(
        &mut self,
        member: MemberIndex,
        command: CoordinationCommand,
    ) -> Result<CoordinationView, ExecutionError> {
        self.enclave(member)?;
        match command {
            CoordinationCommand::Inspect => {}
            CoordinationCommand::WithdrawIdle => self.withdraw_idle(member)?,
            CoordinationCommand::Stop(request) => self.stop(request)?,
            CoordinationCommand::Snapshot(tag) => self.snapshot(member, tag)?,
            CoordinationCommand::Idle(revision) => self.idle(member, Some(revision))?,
            CoordinationCommand::Terminal(terminal) => self.terminal(member, terminal)?,
            CoordinationCommand::Fail(failure) => {
                self.fail(failure);
            }
        }
        Ok(CoordinationView {
            enclave: self.enclave(member)?,
            epoch: self.epoch(),
            revision: self.revision(),
            instruction: self.instruction(member),
            started: self.start_allowed(),
            idle_enabled: self.idle_policy == IdlePolicy::StopWhenIdle,
            failure: self.failure(),
        })
    }

    /// Records prepared bounded resources before any member runs an authored state factory.
    ///
    /// Repeated completed milestones are idempotent. A new milestone after terminal, cleanup, or exit evidence fails.
    pub fn prepared(&mut self, member: MemberIndex) -> Result<(), ExecutionError> {
        let row = self.members.view().get(member).ok_or_else(stale_member)?;
        if row.startup != MemberStartup::Unprepared {
            return Ok(());
        }
        if row.terminal.is_some() || row.cleanup || row.exited {
            return Err(ExecutionError::Invocation);
        }
        self.changed()?;
        self.members.view_mut()[member].startup = MemberStartup::Prepared;
        self.prepared += 1;
        Ok(())
    }

    /// Returns whether every selected member prepared its actual bounded resources.
    pub fn preparation_complete(&self) -> bool {
        self.startup != Startup::Launching && self.prepared == self.members.view().len()
    }

    /// Records successful initialization after every member prepared its bounded resources.
    ///
    /// Repeated readiness is idempotent. A new readiness report after terminal, cleanup, or exit evidence fails.
    pub fn ready(&mut self, member: MemberIndex) -> Result<(), ExecutionError> {
        let row = self.members.view().get(member).ok_or_else(stale_member)?;
        if row.startup == MemberStartup::Ready {
            return Ok(());
        }
        if !self.preparation_complete() || row.terminal.is_some() || row.cleanup || row.exited {
            return Err(ExecutionError::Invocation);
        }
        self.changed()?;
        self.members.view_mut()[member].startup = MemberStartup::Ready;
        self.ready += 1;
        self.release_startup();
        Ok(())
    }

    /// Records completion of the adapter's launch attempts, including an empty deployment.
    pub fn launch_complete(&mut self) -> Result<(), ExecutionError> {
        if self.startup == Startup::Launching {
            self.changed()?;
            self.startup = Startup::AwaitingReadiness;
            self.release_startup();
        }
        Ok(())
    }

    /// Releases startup once launch ends and every member reports readiness without failure.
    fn release_startup(&mut self) {
        if self.failure.is_none()
            && self.startup == Startup::AwaitingReadiness
            && self.ready == self.members.view().len()
        {
            self.startup = Startup::Released;
        }
    }

    /// Returns whether every member initialized successfully before any startup failure.
    ///
    /// Release remains true after a later execution failure. Failure still selects abort and failed status.
    pub fn start_allowed(&self) -> bool {
        self.startup == Startup::Released
    }

    /// Closes fresh external acceptance and publishes a graceful collection or dominant abort decision.
    pub fn stop(&mut self, request: StopRequest) -> Result<(), ExecutionError> {
        if let Some(failure) = self.failure {
            return Err(failure.error);
        }
        let next = match (self.stop, request) {
            (_, StopRequest::Abort) | (StopState::Abort, _) => StopState::Abort,
            (selected @ StopState::Selected { .. }, _) => selected,
            (
                StopState::Gather {
                    delay: previous,
                    idle,
                    count,
                    maximum,
                },
                StopRequest::Graceful { delay },
            ) => StopState::Gather {
                delay: previous.min(delay),
                idle,
                count,
                maximum,
            },
            (_, StopRequest::Graceful { delay }) => StopState::Gather {
                delay,
                idle: false,
                count: 0,
                maximum: None,
            },
        };
        if next != self.stop {
            self.changed()?;
            self.stop = next;
        }
        Ok(())
    }

    /// Reads the current lifecycle instruction for a checked execution-local membership key.
    pub fn instruction(&self, member: MemberIndex) -> StopControl {
        if self.members.view().get(member).is_none() {
            return StopControl::Abort;
        }
        self.stop.instruction()
    }

    /// Retains one safe member snapshot and selects the common tag after every snapshot arrives.
    ///
    /// The running maximum and count avoid another member scan at each report.
    /// Repeated identical reports preserve the revision; a changed report violates the paused-member contract.
    pub fn snapshot(&mut self, member: MemberIndex, tag: Tag) -> Result<(), ExecutionError> {
        let row = self.members.view().get(member).ok_or_else(stale_member)?;
        if let Some(previous) = row.snapshot {
            return if previous == tag {
                Ok(())
            } else {
                Err(ExecutionError::Invocation)
            };
        }
        let StopState::Gather {
            delay,
            idle,
            count,
            maximum,
        } = self.stop
        else {
            return Ok(());
        };
        let maximum = maximum.map_or(tag, |previous| previous.max(tag));
        let next = if count + 1 == self.members.view().len() {
            let tag = if delay.is_zero() {
                maximum
            } else {
                maximum
                    .checked_delay(delay)
                    .map_err(|_| ExecutionError::Timing)?
            };
            StopState::Selected { tag, idle }
        } else {
            StopState::Gather {
                delay,
                idle,
                count: count + 1,
                maximum: Some(maximum),
            }
        };
        self.changed()?;
        self.members.view_mut()[member].snapshot = Some(tag);
        self.stop = next;
        Ok(())
    }

    /// Retains changed machine-owned idle evidence without reading another member's admission state.
    pub fn idle(
        &mut self,
        member: MemberIndex,
        revision: Option<u64>,
    ) -> Result<(), ExecutionError> {
        let previous = self
            .members
            .view()
            .get(member)
            .ok_or_else(stale_member)?
            .idle;
        if self.idle_policy != IdlePolicy::StopWhenIdle
            || self.stop != StopState::None
            || previous == revision
        {
            return Ok(());
        }
        self.changed()?;
        self.members.view_mut()[member].idle = revision;
        self.idle_candidates -= usize::from(previous.is_some());
        self.idle_candidates += usize::from(revision.is_some());
        Ok(())
    }

    /// Withdraws published idle evidence before this member resumes any local machine mutation.
    pub fn withdraw_idle(&mut self, member: MemberIndex) -> Result<(), ExecutionError> {
        if self
            .members
            .view()
            .get(member)
            .ok_or_else(stale_member)?
            .idle
            .is_some()
        {
            self.changed()?;
            self.members.view_mut()[member].idle = None;
            self.idle_candidates -= 1;
        }
        Ok(())
    }

    /// Validates every candidate under the producer lifecycle interlock before closing external acceptance.
    ///
    /// `read` returns the current admission revision and outstanding obligation count for one typed member key.
    /// It acquires only that member's destination gate. It must not acquire lifecycle control again.
    /// The scan runs only after every candidate exists; stale evidence leaves acceptance open.
    pub fn try_idle_stop(
        &mut self,
        mut read: impl FnMut(MemberIndex) -> (u64, u32),
    ) -> Result<bool, ExecutionError> {
        if self.idle_policy != IdlePolicy::StopWhenIdle
            || self.stop != StopState::None
            || self.members.view().is_empty()
            || self.idle_candidates != self.members.view().len()
        {
            return Ok(false);
        }
        if !self
            .members
            .view()
            .iter()
            .all(|(key, row)| row.idle.is_some_and(|revision| read(key) == (revision, 0)))
        {
            return Ok(false);
        }
        self.changed()?;
        self.stop = StopState::Gather {
            delay: Duration::ZERO,
            idle: true,
            count: 0,
            maximum: None,
        };
        Ok(true)
    }

    /// Retains the machine's terminal classification; contradictory repeated reports fail explicitly.
    pub fn terminal(
        &mut self,
        member: MemberIndex,
        terminal: Terminal,
    ) -> Result<(), ExecutionError> {
        let row = self.members.view().get(member).ok_or_else(stale_member)?;
        if let Some(previous) = row.terminal {
            return if previous == terminal {
                Ok(())
            } else {
                Err(ExecutionError::Invocation)
            };
        }
        if row.exited {
            return Err(ExecutionError::Invocation);
        }
        self.changed()?;
        self.members.view_mut()[member].terminal = Some(terminal);
        self.terminals += 1;
        if let Terminal::Failed(error) = terminal {
            self.fail(FailureRecord {
                member: Some(member),
                operation: ExecutionPhase::Running,
                error,
            });
        }
        Ok(())
    }

    /// Records successful application destruction independently of machine termination and platform exit.
    pub fn cleanup_complete(&mut self, member: MemberIndex) -> Result<(), ExecutionError> {
        if !self
            .members
            .view()
            .get(member)
            .ok_or_else(stale_member)?
            .cleanup
        {
            self.changed()?;
            self.members.view_mut()[member].cleanup = true;
            self.cleanups += 1;
        }
        Ok(())
    }

    /// Records execution-context retirement verified by the platform owner, not by the returning worker itself.
    ///
    /// The owner verifies actual exit for launched members or confirms that launch created no context.
    /// Neither report substitutes for successful application cleanup.
    pub fn exited(&mut self, member: MemberIndex) -> Result<(), ExecutionError> {
        if !self
            .members
            .view()
            .get(member)
            .ok_or_else(stale_member)?
            .exited
        {
            self.changed()?;
            self.members.view_mut()[member].exited = true;
            self.exits += 1;
        }
        Ok(())
    }

    /// Returns whether every execution context retired, including after deployment failure.
    pub fn all_retired(&self) -> bool {
        self.exits == self.members.view().len()
    }

    /// Reads retained first failure or complete success without scanning member rows.
    pub fn status(&self) -> DeploymentStatus {
        if let Some(failure) = self.failure {
            return DeploymentStatus::Failed(failure);
        }
        let count = self.members.view().len();
        if self.start_allowed()
            && self.terminals == count
            && self.cleanups == count
            && self.exits == count
        {
            DeploymentStatus::Succeeded
        } else {
            DeploymentStatus::Pending
        }
    }
}
