//! Local machine operations for coordinated deployment shutdown.
//!
//! Each Enclave owns one [`Machine`]. A deployment coordinator selects stop decisions that apply to every participating Enclave.
//! This module lets that coordinator obtain local stop requests, inspect local work, and install the selected stop tag.
//! [`crate::execution::application::ApplicationInstance`] forwards these operations without exposing mutable machine access.
//!
//! `delegate_lifecycle` makes the coordinator responsible for graceful-stop and automatic idle-stop selection.
//! The machine retains callback-authored stop requests until the coordinator takes them through `take_authored_stop`.
//! Event queues, callback reports, route obligations, and shutdown execution remain machine-owned.
//!
//! `safe_stop_tag` returns a local stop boundary that respects machine progress and published reactor completion bounds.
//! The application wrapper refreshes physical clock evidence before `safe_stop_tag` when the profile requires physical mapping.
//! The coordinator gathers each Enclave's boundary before it selects the common stop tag.
//! `install_stop_tag` rejects a tag below the local safe boundary, then starts local draining toward that tag.
//!
//! `idle_evidence` returns an admission revision when the machine has no visible local work and has inspected that revision.
//! New reservations or publications change the revision and invalidate that candidate.
//! The coordinator must recheck every member's revision and outstanding admission count while it closes external admission.
//! A local idle candidate alone does not establish deployment completion or worker exit.
//!
//! The caller holds exclusive machine access for each operation.
//! Admission reads use the selected gate so they serialize with producers.
//! This module owns no deployment member table, platform lock, worker, or wait primitive.
//! It invokes no application callback and destroys no payload value inside a gate closure.
use super::*;

impl<S: SchedulerStorage, E: EffectPolicy> Machine<'_, S, E> {
    /// Assigns deployment-wide stop selection to the coordinator before execution starts.
    pub(crate) fn delegate_lifecycle(&mut self) {
        self.lifecycle.delegated = true;
    }
    /// Yield after all local values at the current tag have been released.
    pub(crate) fn yield_after_tag(&mut self) {
        self.lifecycle.yield_after_tag = true;
    }

    /// Return the last locally retired reaction tag and earliest queued or admitted event.
    /// The caller separately accounts for inbound progress and any external input.
    pub(crate) fn retired_tag<G: AdmissionGate>(
        &mut self,
        gate: &mut G,
    ) -> Option<(Tag, Option<Tag>)> {
        if self.current.is_some()
            || !matches!(self.phase, Phase::Work)
            || self.active_invocations() != 0
            || self.boundary.publication().is_some()
            || self.effects.any_pending()
            || self.modal.is_some()
            || self.release.is_some()
        {
            return None;
        }
        let tag = self.last_executed?;
        let next = self
            .storage
            .parts()
            .events
            .peek()
            .filter(|event| event.suspended.is_none())
            .map(|event| event.tag);
        let staged = gate.with(|state| state.first_tagged().map(|(tag, _)| tag));
        let next = next.into_iter().chain(staged).min();
        next.is_none_or(|candidate| candidate > tag)
            .then_some((tag, next))
    }

    /// Takes one authored request after preceding callback commands reach machine accounting.
    pub(crate) fn take_authored_stop(&mut self) -> Option<StopRequest> {
        self.lifecycle.authored.take()
    }

    /// Reads the local stop floor through `gate`, which protects this machine's admission state.
    pub(crate) fn safe_stop_tag<G: AdmissionGate>(
        &self,
        gate: &mut G,
    ) -> Result<Tag, ExecutionError> {
        let base = self.stop_base(Duration::ZERO)?;
        gate.with(|state| state.stop_after_published(base))
    }
    /// Starts draining toward the common `tag`; `idle` records automatic idle-stop selection.
    ///
    /// `gate` must expose this machine's canonical admission state.
    pub(crate) fn install_stop_tag<G: AdmissionGate>(
        &mut self,
        gate: &mut G,
        tag: Tag,
        idle: bool,
    ) -> Result<(), ExecutionError> {
        if tag < self.safe_stop_tag(gate)? {
            return Err(ExecutionError::Timing);
        }
        self.set_stop_boundary(tag);
        self.lifecycle.idle_stop = idle;
        self.lifecycle.state = LifecycleState::Draining;
        self.boundary.restart_ingress();
        Ok(())
    }
    /// Returns a current idle candidate through this machine's admission `gate`, or `None` if local checks reject it.
    pub(crate) fn idle_evidence<G: AdmissionGate>(&mut self, gate: &mut G) -> Option<u64> {
        if self.lifecycle.stop.is_some()
            || self.lifecycle.pending.is_some()
            || self.lifecycle.authored.is_some()
            || self.active_invocations() > 0
            || self.modal.is_some()
            || self.current.is_some()
            || !matches!(self.phase, Phase::Work)
            || !self.storage.parts().events.is_empty()
            || self.effects.any_pending()
            || self.boundary.publication().is_some()
        {
            return None;
        }
        gate.with(|state| {
            (self.boundary.is_current(state) && *state.outstanding == 0).then_some(*state.revision)
        })
    }
}
