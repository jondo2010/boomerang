//! Apply accepted commands in issue order and propagate each port value to its destinations.

use super::*;

impl<'i, S: SchedulerStorage, E: EffectPolicy> Machine<'i, S, E> {
    /// Spends one charged publication unit and any remaining propagation units.
    /// Returns true after the port's triggers reach the ready frontier.
    #[inline]
    pub(super) fn publish_single_port(
        &mut self,
        slot: BatchSlot,
        port: PortIndex,
        typed: &mut impl RetainedResults<E::Permits>,
        extra: &mut u32,
    ) -> Result<bool, ExecutionError> {
        // Consume this receipt before calling the binding. A rejection cannot replay a moved value.
        self.storage.parts().invocations[slot]
            .active
            .as_mut()
            .unwrap()
            .state = State::Accepted(ResultPlan::Empty);
        if !self.install_retained_port(port, 1, typed)? {
            self.publish_materialized(slot, CommandEffect::SetPort(port), None, 1, typed)?;
            return Ok(false);
        }
        #[cfg(feature = "diagnostics")]
        self.record_output(slot, port);
        Ok(self.propagate_local_output(port, extra))
    }

    /// Propagates local triggers now or saves the cursor for a later turn.
    fn propagate_local_output(&mut self, port: PortIndex, extra: &mut u32) -> bool {
        let triggers = self.prepared.image().enclave().port_triggers(port);
        if *extra == 0 || self.release.is_some() || self.needs_lifecycle_work() {
            self.phase = Phase::Propagate(None, triggers);
            return false;
        }
        *extra -= 1;
        // An uninterrupted publication starts and finishes in Work. Store a cursor only on suspension.
        self.propagate(None, triggers, extra)
    }

    /// Publishes within this turn's quota. Any selected successor stays in the machine until its next preparation unit.
    pub(crate) fn finish_accepted_port(
        &mut self,
        slot: BatchSlot,
        port: PortIndex,
        typed: &mut impl RetainedResults<E::Permits>,
        remaining: u32,
    ) -> Result<(), ExecutionError> {
        let Some(mut extra) = remaining.checked_sub(1) else {
            return Ok(());
        };
        if self.publish_single_port(slot, port, typed, &mut extra)? && extra != 0 {
            self.retire_local_result(slot)?;
        }
        Ok(())
    }

    /// Transfers an already validated output during its charged publication unit.
    pub(crate) fn finish_port_write<V>(
        &mut self,
        slot: BatchSlot,
        port: PortIndex,
        write: crate::storage::PreparedPortWrite<'_, V>,
        value: V,
        mut extra: u32,
        failure: impl FnOnce() -> Option<ExecutionError>,
    ) -> Result<u32, ExecutionError> {
        let epoch = self.profile().epoch;
        let row = &mut self.storage.parts().ports[port].value;
        let was_empty = row.is_none();
        let publication = write.install(
            CurrentPortDestination::new(epoch, port, row, &mut self.release),
            value,
        );
        if was_empty {
            self.storage.mark_current_port(port);
        }
        #[cfg(feature = "diagnostics")]
        self.record_output(slot, port);
        if publication.destroyed_value() {
            if let Some(error) = failure() {
                self.fail(error);
            }
        }
        if self.propagate_local_output(port, &mut extra) && extra != 0 {
            if !matches!(
                self.storage.invocation_values()[slot].active.unwrap().state,
                State::Accepted(ResultPlan::Empty)
            ) {
                return Ok(extra);
            }
            self.retire_local_result(slot)?;
        }
        Ok(0)
    }

    /// Spends the remaining grant on accepted journal entries before the next public turn.
    pub(crate) fn finish_accepted_journal(
        &mut self,
        slot: BatchSlot,
        typed: &mut impl RetainedResults<E::Permits>,
        mut remaining: u32,
    ) -> Result<(), ExecutionError> {
        while remaining != 0
            && self.applying_slot() == Some(slot)
            && self.release.is_none()
            && self.lifecycle.authored.is_none()
            && !self.needs_lifecycle_work()
            && matches!(self.phase, Phase::Work)
        {
            remaining -= 1;
            if let WorkStep::Selected(reaction) =
                self.step_work(None, Some(typed), &mut remaining)?
            {
                self.reserve_selected(reaction, State::Preparing)?;
                self.phase = Phase::Prepare;
            }
        }
        Ok(())
    }

    /// Retires the completed invocation or reuses its slot for a ranked successor.
    pub(crate) fn retire_local_result(&mut self, slot: BatchSlot) -> Result<(), ExecutionError> {
        let issued = self.storage.invocation_values()[slot]
            .active
            .unwrap()
            .sequence;
        let select = S::RANKED_READY && issued == self.sequence;
        if select && S::SINGLE_LANE {
            if let Some(reaction) = self.storage.pop_ranked_ready() {
                if self.storage.parts().reactions[reaction].ready {
                    // The completed publication releases exactly the slot that its successor needs.
                    let sequence = self
                        .next_sequence()
                        .inspect_err(|_| self.retire_invocation(slot))?;
                    self.storage.parts().invocations[slot].active = Some(batch::Active {
                        sequence,
                        reaction,
                        state: State::Preparing,
                    });
                    self.consume_ready(reaction);
                    self.phase = Phase::Prepare;
                    return Ok(());
                }
            } else {
                // The sequence is unchanged and the ranked frontier is empty.
                self.finish_ordinary_work();
            }
            self.retire_invocation(slot);
            return Ok(());
        }
        self.retire_invocation(slot);
        if select {
            if let WorkStep::Selected(reaction) = self.select_ready()? {
                self.reserve_selected(reaction, State::Preparing)?;
                self.phase = Phase::Prepare;
            }
        }
        Ok(())
    }

    /// Consumes one accepted effect before the binding discards its retained value.
    pub(super) fn take_typed_effect(
        &mut self,
        slot: Option<BatchSlot>,
    ) -> Option<(CommandEffect, usize)> {
        let mut parts = self.storage.parts();
        if let Some(slot) = slot {
            let active = parts.invocations[slot]
                .active
                .as_mut()
                .expect("applying invocation");
            match active.state {
                State::Accepted(ResultPlan::Port(port)) => {
                    active.state = State::Accepted(ResultPlan::Empty);
                    return Some((CommandEffect::SetPort(port), 1));
                }
                State::Accepted(ResultPlan::Empty) => return None,
                _ => {}
            }
        }
        let journal = parts.commands;
        let remaining = journal.len();
        Some((journal.pop_planned()?, remaining))
    }

    /// Applies one retained typed command outside admission serialization.
    #[inline(always)]
    pub(super) fn step_typed_result(
        &mut self,
        slot: BatchSlot,
        effect: CommandEffect,
        tag: Option<Tag>,
        remaining: usize,
        typed: &mut impl RetainedResults<E::Permits>,
    ) -> Result<(), ExecutionError> {
        if let CommandEffect::SetPort(port) = effect {
            if self.install_retained_port(port, remaining, typed)? {
                #[cfg(feature = "diagnostics")]
                self.record_output(slot, port);
                self.begin_port_propagation(port);
                return Ok(());
            }
        }
        self.publish_materialized(slot, effect, tag, remaining, typed)
    }

    /// Transfers a typed port from its accepted slot before the machine enables its dependants.
    #[inline]
    fn install_retained_port<R: RetainedResults<E::Permits>>(
        &mut self,
        port: PortIndex,
        remaining: usize,
        typed: &mut R,
    ) -> Result<bool, ExecutionError> {
        let epoch = self.profile().epoch;
        let row = &mut self.storage.parts().ports[port].value;
        let was_empty = row.is_none();
        let destination = CurrentPortDestination::new(epoch, port, row, &mut self.release);
        let Some(publication) = typed.publish_port(destination, remaining)? else {
            return Ok(false);
        };
        if was_empty {
            self.storage.mark_current_port(port);
        }
        if publication.destroyed_value() {
            if let Some(error) = typed.failure_after_release() {
                self.fail(error);
            }
        }
        if R::CAPTURE {
            self.observe_accepted(typed, Accepted::Port(port, self.invocation_tag()))?;
        }
        Ok(true)
    }

    /// Binds a journal entry to its validated effect when the binding returns a handle.
    #[inline(never)]
    fn publish_materialized(
        &mut self,
        slot: BatchSlot,
        effect: CommandEffect,
        tag: Option<Tag>,
        remaining: usize,
        typed: &mut impl RetainedResults<E::Permits>,
    ) -> Result<(), ExecutionError> {
        let command = typed.publish(remaining)?;
        if command.effect() != effect
            || command
                .payload_epoch()
                .is_some_and(|epoch| epoch != self.profile().epoch)
        {
            self.release = match command {
                Command::SetPort { payload, .. } => Some(payload),
                Command::Schedule { payload, .. } => payload,
                _ => None,
            };
            return Err(ExecutionError::Invocation);
        }
        self.apply_report_command(slot, command, tag, Some(typed))
    }

    /// Report only successful local commands. Ordinary runs use the same command dispatch directly.
    #[inline(always)]
    pub(super) fn apply_report_command<R: RetainedResults<E::Permits>>(
        &mut self,
        slot: BatchSlot,
        command: Command,
        resolved: Option<Tag>,
        typed: Option<&mut R>,
    ) -> Result<(), ExecutionError> {
        if !R::CAPTURE {
            return self.apply_command(slot, command, resolved);
        }
        let event = match command {
            Command::SetPort { port, .. } => Some(Accepted::Port(port, self.invocation_tag())),
            Command::Stop(request) if self.failure.is_none() && !self.lifecycle.delegated => {
                Some(Accepted::Stop(request, self.invocation_tag()))
            }
            _ => None,
        };
        self.apply_command(slot, command, resolved)?;
        if let (Some(binding), Some(event)) = (typed, event) {
            self.observe_accepted(binding, event)?;
        }
        Ok(())
    }

    /// Publishes one accepted command using the canonical invocation row.
    #[inline(never)]
    fn apply_command(
        &mut self,
        slot: BatchSlot,
        command: Command,
        resolved: Option<Tag>,
    ) -> Result<(), ExecutionError> {
        match command {
            Command::Stop(_) if self.failure.is_some() => {}
            Command::Stop(request) => {
                if self.lifecycle.delegated {
                    self.lifecycle.authored = Some(request);
                } else {
                    self.request_stop(request)?;
                }
            }
            Command::Schedule {
                action,
                delay,
                payload,
            } => {
                let origin = self.invocation_tag();
                let tag =
                    match resolved.map_or_else(|| self.scheduled_tag(action, origin, delay), Ok) {
                        Ok(tag) => tag,
                        Err(error) => {
                            self.release = payload;
                            return Err(error);
                        }
                    };
                // Earlier commands in this report and earlier lanes are now visible.
                // Only competing logical writes to the same action share this sequence.
                let tag = match self.next_action_tag(action, tag) {
                    Ok(next) => next,
                    Err(error) => {
                        self.release = payload;
                        return Err(error);
                    }
                };
                self.publish_action(slot, action, tag, payload)?;
            }
            #[cfg(feature = "replay")]
            Command::WakeAt { action, tag } => {
                if self.next_action_tag(action, tag)? != tag {
                    return Err(ExecutionError::Timing);
                }
                self.publish_action(slot, action, tag, None)?;
            }
            Command::SetPort { port, payload } => {
                let current_port = payload.current_port();
                if current_port.is_some_and(|current| current != port) {
                    self.release = Some(payload);
                    return Err(ExecutionError::Invocation);
                }
                if self.prepared.image().has_delays() {
                    self.publish_delayed(slot, port, payload)?;
                } else {
                    self.install_port(port, payload);
                }
                #[cfg(feature = "diagnostics")]
                self.record_output(slot, port);
                #[cfg(feature = "telemetry")]
                if let Some(state) = &self.observer.0 {
                    state.increment_set_ports();
                }
            }
            Command::Mode(effect) => {
                self.modal_revision = self
                    .modal_revision
                    .checked_add(1)
                    .ok_or(ExecutionError::GenerationExhausted)?;
                let active = self.storage.invocation_values()[slot].active.unwrap();
                self.modal = Some(ModalWork::transition(
                    effect,
                    active.reaction,
                    self.invocation_tag(),
                    self.modal_revision,
                ));
            }
        }
        Ok(())
    }

    /// Insert an accepted action and charge only events inside the stop boundary.
    #[inline(always)]
    fn publish_action(
        &mut self,
        slot: BatchSlot,
        action: ActionIndex,
        tag: Tag,
        payload: Option<PayloadHandle>,
    ) -> Result<(), ExecutionError> {
        let uses_slot = !self.discards_scheduled(tag);
        self.enqueue(action, tag, payload)?;
        #[cfg(feature = "diagnostics")]
        self.record(crate::diagnostics::Event::Admission {
            origin: "logical",
            target: EventTarget::Action(action),
            tag,
            sequence: uses_slot.then_some(self.sequence),
            outcome: if uses_slot { "accepted" } else { "discarded" },
        });
        #[cfg(feature = "telemetry")]
        if let Some(state) = &self.observer.0 {
            state.add_scheduled_actions(1);
        }
        if uses_slot {
            self.use_result_capacity(slot, true);
        }
        Ok(())
    }

    /// Shares the output payload among delayed destinations that precede the stop boundary.
    #[inline(never)]
    fn publish_delayed(
        &mut self,
        slot: BatchSlot,
        port: PortIndex,
        mut payload: PayloadHandle,
    ) -> Result<(), ExecutionError> {
        let origin = self.invocation_tag();
        let destinations = self
            .prepared
            .image()
            .delayed_outputs(port)
            .filter_map(|(input, ns)| {
                let tag = origin
                    .checked_delay(Duration::from_nanos(ns))
                    .expect("validated delay");
                (!self.discards_scheduled(tag)).then_some((input, tag))
            });
        let count = destinations.count();
        if count != 0 {
            let mut handles = match payload.split(count as u32) {
                Ok(handles) => handles,
                Err(error) => {
                    self.release = Some(payload);
                    return Err(error);
                }
            };
            for (input, ns) in self.prepared.image().delayed_outputs(port) {
                let tag = origin
                    .checked_delay(Duration::from_nanos(ns))
                    .expect("validated delay");
                if self.discards_scheduled(tag) {
                    continue;
                }
                let scope = self.image().enclave().ports()[input].scope();
                let state = &self.storage.parts().scopes[scope];
                let suspended = (!state.active).then_some(state.suspended_at.unwrap_or(origin));
                let sequence = self.next_sequence()?;
                self.storage
                    .parts()
                    .events
                    .push(Event {
                        tag,
                        sequence,
                        target: EventTarget::LocalPort(input),
                        modal_revision: self.modal_revision,
                        payload: handles.next(),
                        suspended,
                    })
                    .map_err(|_| ExecutionError::Capacity { resource: "events" })?;
                #[cfg(feature = "diagnostics")]
                self.record(crate::diagnostics::Event::Admission {
                    origin: "delay",
                    target: EventTarget::LocalPort(input),
                    tag,
                    sequence: Some(sequence),
                    outcome: "accepted",
                });
                self.use_result_capacity(slot, true);
            }
        }
        self.install_port(port, payload);
        Ok(())
    }

    /// Replaces the current port handle and starts propagation.
    pub(super) fn install_port(&mut self, port: PortIndex, payload: PayloadHandle) {
        let current_port = payload.current_port();
        self.direct_port_inputs &= current_port.is_some();
        // The binding replaces a direct value before returning its new identity.
        let old = self.storage.parts().ports[port].value.replace(payload);
        if old.is_none() {
            self.storage.mark_current_port(port);
        }
        self.release = old.filter(|id| current_port.is_none() || id.current_port() != current_port);
        self.begin_port_propagation(port);
    }

    /// Selects outbound publication or local trigger traversal for the new port value.
    #[inline]
    fn begin_port_propagation(&mut self, port: PortIndex) {
        self.phase = if S::RANKED_READY || self.image().enclave().routes().is_empty() {
            Phase::Propagate(None, self.prepared.image().enclave().port_triggers(port))
        } else {
            Phase::Publish(port, self.image().enclave().routes().keys())
        };
    }
}
