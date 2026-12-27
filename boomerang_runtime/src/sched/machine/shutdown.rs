//! Drain work at the stop boundary and release resources in bounded steps.

use super::*;

impl<'i, S: SchedulerStorage, E: EffectPolicy> Machine<'i, S, E> {
    /// Queues one declared shutdown reaction when its compiled scope remains active.
    fn shutdown_reaction(&mut self, entry: LifecycleReactionImage) -> Result<(), ExecutionError> {
        let reaction = entry.reaction().reaction();
        let scope = self.image().enclave().reactions()[reaction].scope();
        let state = &self.storage.parts().scopes[scope];
        if !state.active && !state.entered {
            return Ok(());
        }
        self.storage.parts().reactions[reaction].shutdown = true;
        let sequence = self.next_sequence()?;
        self.storage
            .parts()
            .events
            .push(Event {
                tag: self.lifecycle.stop.unwrap(),
                sequence,
                target: EventTarget::Reaction {
                    reaction,
                    input: Some(entry.action()),
                },
                payload: None,
                suspended: None,
                modal_revision: self.modal_revision,
            })
            .map_err(|_| ExecutionError::Capacity {
                resource: "shutdown events",
            })
    }
    /// Tests current control state before constructing a lifecycle transition result.
    #[inline]
    pub(super) fn needs_lifecycle_work(&mut self) -> bool {
        self.lifecycle.pending.is_some()
            || self.failure.is_some()
            || !matches!(self.lifecycle.stage, ShutdownStage::Normal)
            || (self.current.is_none() && self.stop_needs_drain_check())
    }

    /// The earliest executable event proves local work remains before the stop boundary.
    fn stop_needs_drain_check(&mut self) -> bool {
        let Some(stop) = self.lifecycle.stop else {
            return false;
        };
        if self.current.is_some()
            || !matches!(self.phase, Phase::Work)
            || self.active_invocations() != 0
            || self.modal.is_some()
        {
            return false;
        }
        let include_boundary = self.lifecycle.shutdown_started || self.lifecycle.inclusive;
        !self.storage.parts().events.peek().is_some_and(|event| {
            event.suspended.is_none()
                && (event.tag < stop || (include_boundary && event.tag == stop))
        })
    }

    /// Processes pending lifecycle control and shutdown outside the ordinary work loop's inline body.
    #[inline(never)]
    pub(super) fn step_lifecycle_control<G: AdmissionGate>(
        &mut self,
        gate: &mut G,
    ) -> Result<Option<Handoff<E::Permits>>, ExecutionError> {
        if let Some(request) = self.lifecycle.pending {
            self.step_stop_request(gate, request)?;
            return Ok(Some(Handoff::Continue));
        }
        if matches!(self.lifecycle.stage, ShutdownStage::Done) {
            return Ok(Some(Handoff::Terminal(self.terminal())));
        }
        if self.failure.is_some() {
            self.lifecycle.state = LifecycleState::Failed;
            if self.issued_count() > 0 {
                return Ok(Some(Handoff::Terminal(self.terminal())));
            }
            if matches!(self.lifecycle.stage, ShutdownStage::Normal) {
                gate.with(|s| *s.closed = true);
                self.lifecycle.stage = ShutdownStage::Admissions(None);
            }
        }
        // An empty queue cannot advance a native application to its horizon.
        // Keep admission open until the clock reaches the boundary.
        if self.lifecycle.inclusive
            && !self.lifecycle.shutdown_started
            && matches!(self.lifecycle.stage, ShutdownStage::Normal)
            && self.profile().pacing == crate::execution::setup::Pacing::Native
            && self.stop_needs_drain_check()
        {
            let elapsed = self.lifecycle.stop.expect("application horizon").offset();
            if self.sample.is_none_or(|s| s.elapsed < elapsed)
                && gate.with(|s| {
                    s.first_tagged()
                        .is_none_or(|(tag, _)| self.lifecycle.excludes(tag))
                })
            {
                return Ok(Some(Handoff::Pending(WaitSet {
                    physical_release: Some(ClockSample {
                        epoch: self.profile().epoch,
                        elapsed,
                    }),
                    ..Default::default()
                })));
            }
        }
        if self.begin_shutdown_if_drained(gate) {
            return Ok(Some(Handoff::Continue));
        }
        if let Some(transition) = self.step_shutdown_invocation()? {
            return Ok(Some(transition));
        }
        self.step_shutdown_stage(gate)
    }
    /// Services one stop request without advancing the queue under modal preview.
    pub(crate) fn service_preview_stop<G: AdmissionGate>(
        &mut self,
        gate: &mut G,
    ) -> Result<bool, ExecutionError> {
        let Some(request) = self.lifecycle.pending else {
            return Ok(false);
        };
        self.step_stop_request(gate, request)?;
        Ok(true)
    }

    /// Reports an abort after the stop unit closes admission.
    pub(crate) fn aborting(&self) -> bool {
        self.lifecycle.abort
    }

    /// Consumes one reserved stop-control unit. Graceful assignment checks one reactor bound per unit.
    pub(super) fn step_stop_request<G: AdmissionGate>(
        &mut self,
        gate: &mut G,
        request: StopRequest,
    ) -> Result<(), ExecutionError> {
        match request {
            StopRequest::Abort => {
                gate.with(|s| *s.closed = true);
                self.lifecycle.pending = None;
                self.lifecycle.abort = true;
                self.lifecycle.assign = None;
                self.lifecycle.state = LifecycleState::Draining;
                self.lifecycle.stage = ShutdownStage::Admissions(None);
            }
            StopRequest::Graceful { delay } => {
                let Some((mut reactors, base)) = self.lifecycle.assign else {
                    self.lifecycle.assign = Some((
                        gate.with(|state| state.stop_reactors()),
                        self.stop_base(delay)?,
                    ));
                    return Ok(());
                };
                if let Some(reactor) = reactors.next() {
                    let tag = gate.with(|state| state.stop_after_reactor(base, reactor))?;
                    self.lifecycle.assign = Some((reactors, tag));
                    return Ok(());
                }
                let stop = gate.with(|state| {
                    if self.lifecycle.idle_stop && *state.outstanding != 0 {
                        return None;
                    }
                    *state.closed = true;
                    Some(base)
                });
                self.lifecycle.pending = None;
                self.lifecycle.assign = None;
                if let Some(tag) = stop {
                    if self.lifecycle.stop.is_none_or(|old| tag <= old) {
                        self.set_stop_boundary(tag);
                    }
                    self.lifecycle.state = LifecycleState::Draining;
                } else {
                    self.lifecycle.idle_stop = false;
                }
            }
        }
        Ok(())
    }

    /// Starts cleanup only after all executable work before the stop boundary has drained.
    fn begin_shutdown_if_drained<G: AdmissionGate>(&mut self, gate: &mut G) -> bool {
        if matches!(self.lifecycle.stage, ShutdownStage::Normal) && self.stop_needs_drain_check() {
            let pending = gate.with(|state| {
                state
                    .first_tagged()
                    .is_some_and(|(tag, _)| !self.lifecycle.excludes(tag))
            });
            if !pending {
                if self.lifecycle.delegated && !self.lifecycle.shutdown_started {
                    match self.routes_drained_before_stop(gate) {
                        routes::DrainStatus::Progress => return true,
                        routes::DrainStatus::Blocked => return false,
                        routes::DrainStatus::Complete => {}
                    }
                }
                self.lifecycle.stage = if self.lifecycle.shutdown_started {
                    ShutdownStage::Wait
                } else {
                    ShutdownStage::Admissions(None)
                };
            }
        }
        false
    }

    /// Cancels one unissued permit-preparation unit or waits for the actual issued invocation report.
    fn step_shutdown_invocation(&mut self) -> Result<Option<Handoff<E::Permits>>, ExecutionError> {
        if !matches!(
            self.lifecycle.stage,
            ShutdownStage::Normal | ShutdownStage::Done
        ) && self.preparing_slot().is_some()
        {
            if self.effects.cancel_preparation()? {
                self.retire_invocation(self.preparing_slot().unwrap());
                self.phase = Phase::Work;
            }
            return Ok(Some(Handoff::Continue));
        }
        if !matches!(
            self.lifecycle.stage,
            ShutdownStage::Normal | ShutdownStage::Done
        ) && self.issued_count() > 0
        {
            return Ok(Some(Handoff::Pending(WaitSet {
                active_invocation: true,
                lifecycle: true,
                ..WaitSet::default()
            })));
        }

        if !matches!(
            self.lifecycle.stage,
            ShutdownStage::Normal | ShutdownStage::Done
        ) && self.active_invocations() > 0
        {
            let slot = self.batch.imports.peek().unwrap();
            let active = self.storage.invocation_values()[slot].active.unwrap();
            if self.effects.applying_report(slot, active.sequence) {
                self.step_effects()?;
                return Ok(Some(Handoff::Continue));
            }
        }
        Ok(None)
    }

    /// Executes one shutdown stage without consuming an additional turn-quota unit.
    fn step_shutdown_stage<G: AdmissionGate>(
        &mut self,
        gate: &mut G,
    ) -> Result<Option<Handoff<E::Permits>>, ExecutionError> {
        // Retain each iterator if shutdown declaration insertion fails.
        match &self.lifecycle.stage {
            ShutdownStage::Normal => return Ok(None),
            ShutdownStage::Admissions(index) => {
                if index.is_none() && self.lifecycle.inclusive {
                    gate.with(|state| *state.closed = true);
                }
                return self.drain_admission(gate, *index);
            }
            ShutdownStage::Events => self.drain_event(),
            ShutdownStage::Actions(index) => self.drain_action(*index),
            ShutdownStage::Ports(index) => self.drain_port(*index),
            ShutdownStage::Commands => self.drain_command(),
            ShutdownStage::Reactions(index) => self.drain_reaction(*index),
            ShutdownStage::Global(entries) => self.step_global_shutdown(entries.clone())?,
            ShutdownStage::Scopes { scopes, entries } => {
                self.step_scope_shutdown(*scopes, entries.clone())?
            }
            ShutdownStage::Wait => {
                if self.lifecycle.abort || self.failure.is_some() {
                    if self.effects.any_pending() {
                        // The execution cause is already fixed. Retire one unit without waiting on the driver.
                        if let EffectStep::Resolved(update) = self.effects.cancel_pending()? {
                            self.retain_effect(update)?;
                        }
                        return Ok(Some(Handoff::Continue));
                    }
                } else if self.effects.any_pending() || !self.lifecycle.driver_released {
                    return Ok(Some(Handoff::Pending(WaitSet {
                        effects: self.effects.any_pending(),
                        lifecycle: true,
                        ..WaitSet::default()
                    })));
                }
                self.lifecycle.stage =
                    ShutdownStage::Finality(self.image().enclave().reactors().keys());
            }
            ShutdownStage::Finality(index) => self.publish_shutdown_finality(gate, *index),
            ShutdownStage::RouteFinality(index) => return self.step_final_routes(gate, *index),
            ShutdownStage::RouteSettlement(keys) => return self.step_route_settlement(gate, *keys),
            ShutdownStage::Done => unreachable!(),
        }
        if let Some(payload) = self.release.take() {
            return Ok(Some(Handoff::Release(payload)));
        }
        Ok(Some(Handoff::Continue))
    }

    /// Drains or discards one admission row under its gate. Transfers accepted payload ownership after the gate returns.
    fn drain_admission<G: AdmissionGate>(
        &mut self,
        gate: &mut G,
        cursor: Option<Keys<AdmissionSlot>>,
    ) -> Result<Option<Handoff<E::Permits>>, ExecutionError> {
        let mut keys = cursor;
        let mut pending_staging = false;
        let mut pending_reservation = false;
        let (slot, record, payload) = gate.with(|s| {
            let mut cursor = keys.unwrap_or_else(|| s.slots.keys());
            let slot = cursor.next();
            keys = Some(cursor);
            let Some(slot) = slot else {
                return Ok::<_, ExecutionError>((None, None, None));
            };
            pending_reservation = self.lifecycle.delegated && !self.lifecycle.abort && self.failure.is_none()
                && matches!(s.slots[slot].state, Some(crate::sched::admission::AcceptedState::Reserved { .. }
                    | crate::sched::admission::AcceptedState::ReservedRoute { .. }));
            if pending_reservation { return Ok((Some(slot), None, None)); }
            pending_staging = !self.lifecycle.abort && self.failure.is_none()
                && matches!(s.slots[slot].state,
                    Some(crate::sched::admission::AcceptedState::Staged { tag, .. }
                        | crate::sched::admission::AcceptedState::Claimed { tag, .. })
                        if !self.lifecycle.excludes(tag));
            let drain = !self.lifecycle.abort && self.failure.is_none()
                && matches!(&s.slots[slot].state, Some(crate::sched::admission::AcceptedState::Accepted { tag, .. }) if !self.lifecycle.excludes(*tag));
            let events = self.storage.parts().events;
            if drain && events.len() == events.capacity() {
                pending_staging = true;
                Ok((Some(slot), None, None))
            } else if drain {
                Ok((Some(slot), s.take(slot)?, None))
            } else {
                Ok((Some(slot), None, s.discard(slot)?))
            }
        })?;
        if pending_reservation {
            return Ok(Some(Handoff::Pending(WaitSet {
                lifecycle: true,
                input: true,
                ..WaitSet::default()
            })));
        }
        if pending_staging {
            self.lifecycle.stage = ShutdownStage::Normal;
            self.boundary.restart_ingress();
            return Ok(Some(Handoff::Continue));
        }
        if let Some((claim, _, _, payload)) = record {
            self.commit_ingress(gate, claim, payload)?;
            self.lifecycle.stage = ShutdownStage::Normal;
            self.boundary.restart_ingress();
            return Ok(Some(Handoff::Continue));
        }
        if let Some(payload) = payload {
            self.release = Some(payload);
        }
        self.lifecycle.stage = if slot.is_some() {
            ShutdownStage::Admissions(keys)
        } else {
            ShutdownStage::Events
        };

        if let Some(payload) = self.release.take() {
            return Ok(Some(Handoff::Release(payload)));
        }
        Ok(Some(Handoff::Continue))
    }

    /// Removes one queued event and retains its payload for release.
    fn drain_event(&mut self) {
        if let Some(event) = self.storage.parts().events.pop() {
            self.release = event.payload;
        } else if self.lifecycle.inclusive
            && self.current.is_some()
            && self.current == self.lifecycle.stop
            && self.failure.is_none()
            && !self.lifecycle.abort
        {
            self.lifecycle.stage =
                ShutdownStage::Global(self.image().enclave().shutdown_reactions().iter().copied());
        } else {
            let keys = match self.phase {
                Phase::CleanActions(keys) => keys,
                _ => self.take_action_cleanup(),
            };
            self.lifecycle.stage = ShutdownStage::Actions(keys);
        }
    }

    /// Removes one action value or advances cleanup to port values.
    fn drain_action(&mut self, mut keys: Keys<ActionIndex>) {
        if let Some(action) = keys.next() {
            self.release = self.storage.parts().actions[action].value.take();
            self.lifecycle.stage = ShutdownStage::Actions(keys);
        } else {
            self.lifecycle.stage = ShutdownStage::Ports(self.image().enclave().ports().keys());
        }
    }

    /// Removes one port value or advances cleanup to commands.
    fn drain_port(&mut self, mut keys: Keys<PortIndex>) {
        if let Some(port) = self.storage.next_cleanup_port(&mut keys) {
            self.release = self.storage.parts().ports[port].value.take();
            self.lifecycle.stage = ShutdownStage::Ports(keys);
        } else {
            self.lifecycle.stage = ShutdownStage::Commands;
        }
    }

    /// Removes one command or cancels the drained invocation and modal cursor.
    fn drain_command(&mut self) {
        if let Some(command) = self.storage.parts().commands.pop() {
            self.release = match command {
                Command::Schedule { payload, .. } => payload,
                Command::SetPort { payload, .. } => Some(payload),
                _ => None,
            };
        } else {
            if let Some(slot) = self
                .batch
                .imports
                .peek()
                .filter(|_| self.active_invocations() > 0)
            {
                self.retire_invocation(slot);
                return;
            }
            self.release = self.modal.take().and_then(ModalWork::cancel);
            self.current = None;
            self.phase = Phase::Work;
            self.lifecycle.stage =
                ShutdownStage::Reactions(self.image().enclave().reactions().keys());
        }
    }

    /// Clears one ready reaction or selects shutdown injection or effect drain.
    fn drain_reaction(&mut self, mut keys: Keys<ReactionIndex>) {
        let next = if S::RANKED_READY {
            self.storage.pop_ranked_ready()
        } else {
            keys.next()
        };
        if let Some(reaction) = next {
            self.storage.parts().reactions[reaction].ready = false;
            self.lifecycle.stage = ShutdownStage::Reactions(keys);
        } else if self.lifecycle.abort || self.failure.is_some() {
            self.lifecycle.stage = ShutdownStage::Wait;
        } else {
            self.lifecycle.stage =
                ShutdownStage::Global(self.image().enclave().shutdown_reactions().iter().copied());
        }
    }

    /// Checks the global shutdown table for this reaction and action pair.
    pub(super) fn global_shutdown_contains(
        global: &[LifecycleReactionImage],
        entry: LifecycleReactionImage,
    ) -> bool {
        global
            .binary_search_by_key(&entry.reaction(), |decl| decl.reaction())
            .is_ok_and(|i| global[i].action() == entry.action())
    }

    /// Resumes ingress checks after the machine queues shutdown reactions.
    fn finish_shutdown_injection(&mut self) {
        self.lifecycle.shutdown_started = true;
        self.lifecycle.stage = ShutdownStage::Normal;
        self.boundary.restart_ingress();
    }

    /// Inspects one global shutdown declaration and queues its eligible reaction.
    fn step_global_shutdown(
        &mut self,
        mut entries: ShutdownEntries<'i>,
    ) -> Result<(), ExecutionError> {
        if let Some(entry) = entries.next() {
            self.shutdown_reaction(entry)?;
            self.lifecycle.stage = ShutdownStage::Global(entries);
        } else if self.has_scoped_shutdown {
            self.lifecycle.stage =
                self.scope_shutdown_stage(self.image().enclave().scopes().keys());
        } else {
            self.finish_shutdown_injection();
        }

        Ok(())
    }

    /// Inspects one scope shutdown entry or advances the scope cursor.
    fn step_scope_shutdown(
        &mut self,
        mut scopes: Keys<ScopeIndex>,
        mut entries: ShutdownEntries<'i>,
    ) -> Result<(), ExecutionError> {
        if scopes.peek().is_some() {
            if let Some(reaction) = entries.next() {
                if !Self::global_shutdown_contains(
                    self.image().enclave().shutdown_reactions(),
                    reaction,
                ) {
                    self.shutdown_reaction(reaction)?;
                }
                self.lifecycle.stage = ShutdownStage::Scopes { scopes, entries };
            } else {
                scopes.next();
                self.lifecycle.stage = self.scope_shutdown_stage(scopes);
            }
        } else {
            self.finish_shutdown_injection();
        }

        Ok(())
    }

    /// Initializes the current scope's declarations without consuming a shutdown work unit.
    fn scope_shutdown_stage(&self, scopes: Keys<ScopeIndex>) -> ShutdownStage<'i> {
        let entries = scopes
            .peek()
            .map(|scope| self.image().enclave().scope_shutdown_reactions(scope))
            .unwrap_or(&[])
            .iter()
            .copied();
        ShutdownStage::Scopes { scopes, entries }
    }

    /// Publishes one terminal reactor bound under the admission gate or completes the lifecycle.
    fn publish_shutdown_finality<G: AdmissionGate>(
        &mut self,
        gate: &mut G,
        mut keys: Keys<ReactorIndex>,
    ) {
        if gate.with(|state| *state.outstanding != 0) {
            return;
        }
        if let Some(reactor) = keys.next() {
            if !self.lifecycle.abort && self.failure.is_none() {
                gate.with(|s| {
                    let bound = crate::time::ProgressBound::ThroughTime(Duration::MAX);
                    s.publish_bound(reactor, bound);
                    self.storage.parts().reactors[reactor].finality = Some(bound);
                });
            }
            self.lifecycle.stage = ShutdownStage::Finality(keys);
        } else {
            self.lifecycle.stage =
                ShutdownStage::RouteFinality(self.image().enclave().routes().keys());
        }
    }
}
