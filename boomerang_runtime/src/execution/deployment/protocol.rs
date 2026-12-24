//! Typed requests between one application participant and its deployment coordinator.
//!
//! A platform implements `CoordinationAccess` through direct exclusive access or a request/reply channel.
//! A reply acknowledges completed coordinator mutation before the participant resumes its application machine.
//! In particular, idle withdrawal must complete before any local machine mutation.
//! Ordinary turns send no request while the published coordinator revision remains unchanged.

use super::{FailureRecord, StopControl};
use crate::{
    sched::{lifecycle::StopRequest, machine::Terminal},
    time::{ExecutionEpoch, Tag},
};
use boomerang_runtime_types::image::EnclaveId;

/// Bounded participant operation, independent of application payload transport.
#[derive(Clone, Copy, Debug)]
pub enum CoordinationCommand {
    /// Read current control without changing member evidence.
    Inspect,
    /// Remove idle evidence before the application resumes mutation.
    WithdrawIdle,
    /// Forward an authored or platform stop request.
    Stop(StopRequest),
    /// Report a safe stop boundary and pause local mutation until selection or abort.
    Snapshot(Tag),
    /// Report the admission revision that supports local quiescence.
    Idle(u64),
    /// Retain the machine's final classification.
    Terminal(Terminal),
    /// Select the first deployment failure before later cleanup.
    Fail(FailureRecord),
}

/// Coordinator evidence returned after a participant operation completes.
#[derive(Clone, Copy, Debug)]
pub struct CoordinationView {
    /// Stable identity assigned to the requested member during deployment setup.
    pub enclave: EnclaveId<'static>,
    /// Timeline identity shared by the selected applications.
    pub epoch: ExecutionEpoch,
    /// Revision corresponding to this complete decision view.
    pub revision: u64,
    /// Current common-stop command for the requested participant.
    pub instruction: StopControl,
    /// Permanent release after every factory completes successfully.
    pub started: bool,
    /// True when the deployment requests validated automatic idle termination.
    pub idle_enabled: bool,
    /// Selected first failure, retained independently of cleanup.
    pub failure: Option<FailureRecord>,
}
