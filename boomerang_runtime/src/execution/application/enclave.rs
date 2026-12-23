//! Scheduler operations for one Enclave under deployment control.

use super::Application;
use crate::{
    error::ExecutionError,
    execution::driver::DriverStep,
    sched::lifecycle::StopRequest,
    time::{ExecutionEpoch, Tag},
};
use boomerang_runtime_types::image::EnclaveId;

/// An application whose coordinator selects a common stop tag.
///
/// The application retains its machine, admission gate and typed bindings.
/// Call [`Self::delegate_lifecycle`] before the first turn.
/// Coordinators with staged input use [`IngressEnclave::step_with_ingress`] through shutdown.
/// Only [`DriverStep::Terminal`] confirms that local execution ended.
pub trait Enclave: Application {
    /// Return the stable Enclave identity for deployment membership checks.
    fn enclave(&self) -> EnclaveId<'static>;
    /// Return the execution epoch of the prepared resources.
    fn epoch(&self) -> ExecutionEpoch;
    /// Delegate graceful and idle stop decisions to the coordinator.
    ///
    /// Call this before the first execution turn.
    /// The coordinator must collect authored requests.
    /// It must install the common stop decision.
    fn delegate_lifecycle(&mut self);
    /// Take the next stop request from a reaction.
    ///
    /// The machine retains the request after it accepts the preceding reaction commands.
    fn take_authored_stop(&mut self) -> Option<StopRequest>;
    /// Compute the minimum safe stop tag from scheduler state and admitted input.
    ///
    /// Physical profiles first refresh clock evidence outside the admission gate.
    /// The coordinator selects a common tag from every member's evidence before execution resumes.
    fn safe_stop_tag(&mut self) -> Result<Tag, ExecutionError>;
    /// Install the coordinator's common stop `tag` without applying another delay.
    ///
    /// `idle` identifies a deployment-wide idle decision instead of an explicit graceful-stop request.
    /// The machine rejects a tag below its current safe boundary.
    fn install_stop_tag(&mut self, tag: Tag, idle: bool) -> Result<(), ExecutionError>;
    /// Return the admission revision when the machine is idle, or `None` if work remains.
    ///
    /// This result supplies a candidate for deployment-wide idle validation.
    /// The coordinator must revalidate each member's revision and outstanding count while it closes external admission.
    fn idle_evidence(&mut self) -> Option<u64>;
    /// Return from the driver after each tag cleanup, before the next event enters execution.
    /// Enable this before stepping a participant that coordinates every tag.
    fn yield_after_tag(&mut self);
    /// Read the last retired reaction tag and next queued or admitted event between execution turns.
    /// This local snapshot excludes future ingress. It does not establish global completion.
    fn retired_tag(&mut self) -> Option<(Tag, Option<Tag>)>;
}

/// An Enclave that can transfer typed input from its admission gate to its bindings.
///
/// Applications without typed ingress still support [`Enclave`] lifecycle decisions.
pub trait IngressEnclave: Enclave {
    /// Receive at most one platform input. Transfer at most one staged value before a bounded driver turn.
    ///
    /// The optional [`crate::execution::ingress::IngressGate::receive`] hook never waits for a message.
    /// Channel adapters validate captured values there. Direct ingress gates use its empty default implementation.
    /// Temporary worker-storage exhaustion retains the original staging slot and its assigned tag.
    /// Worker payload handles remain admitted until the bounded machine accepts them into executable work.
    fn step_with_ingress(&mut self) -> Result<DriverStep, ExecutionError>;
}
