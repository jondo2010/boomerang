//! Assign action tags, insert events and resume timer delivery.

use super::*;

impl<'i, S: SchedulerStorage, E: EffectPolicy> Machine<'i, S, E> {
    /// Allocates the next machine sequence number without wraparound.
    pub(super) fn next_sequence(&mut self) -> Result<u64, ExecutionError> {
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or(ExecutionError::GenerationExhausted)?;
        Ok(self.sequence)
    }
    /// Calculates the tag of an authored schedule using its scope's current scheduling origin.
    pub(super) fn scheduled_tag(
        &mut self,
        action: ActionIndex,
        origin: Tag,
        delay: Duration,
    ) -> Result<Tag, ExecutionError> {
        let row = &self.prepared.image().enclave().actions()[action];
        if S::RANKED_READY {
            // Setup excludes modal scopes for this readiness index.
            return crate::sched::modes::scheduled_from(row.timing(), origin, delay);
        }
        crate::sched::modes::scheduled_tag(
            row.timing(),
            &self.storage.parts().scopes[row.scope()],
            origin,
            delay,
        )
    }

    /// Advances the microstep past queued logical occurrences of the same action at this offset.
    pub(super) fn next_action_tag(
        &mut self,
        action: ActionIndex,
        mut tag: Tag,
    ) -> Result<Tag, ExecutionError> {
        if self.discards_scheduled(tag)
            || !matches!(
                self.image().enclave().actions()[action].timing(),
                ActionTiming::Standard {
                    domain: TimingDomain::Logical,
                    ..
                }
            )
        {
            return Ok(tag);
        }
        let events = self.storage.parts().events;
        for i in 0..events.len() {
            let Some(event) = events.at(i) else { continue };
            if matches!(event.target,EventTarget::Action(key) if key==action)
                && event.tag.offset() == tag.offset()
                && event.tag >= tag
            {
                tag = event
                    .tag
                    .checked_delay(Duration::ZERO)
                    .map_err(|_| ExecutionError::Timing)?;
            }
        }
        Ok(tag)
    }

    /// Reports whether lifecycle control discards a normally queued event.
    pub(super) fn discards_scheduled(&self, tag: Tag) -> bool {
        // A suspended scope can compute a tag before the stop boundary.
        // Nothing scheduled during idle shutdown can restart ordinary work.
        self.lifecycle.shutdown_started || self.lifecycle.abort || self.lifecycle.excludes(tag)
    }

    /// Accounts for a sequence and an optional heap insertion performed by an accepted result.
    pub(super) fn use_result_capacity(&mut self, slot: BatchSlot, event: bool) {
        let mut parts = self.storage.parts();
        let state = &mut parts.invocations[slot].active.as_mut().unwrap().state;
        if let State::Accepted(ResultPlan::Journal(capacity)) = state {
            capacity.sequences = capacity.sequences.saturating_sub(1);
            capacity.events = capacity.events.saturating_sub(usize::from(event));
        }
    }

    /// Transfers a payload into an action event or retains it for release when insertion fails or stop policy cancels delivery.
    pub(super) fn enqueue(
        &mut self,
        action: ActionIndex,
        tag: Tag,
        payload: Option<PayloadHandle>,
    ) -> Result<(), ExecutionError> {
        if self.discards_scheduled(tag) {
            self.release = payload;
            return Ok(());
        }
        let image = self.prepared.image().enclave();
        let state = &self.storage.parts().scopes[image.actions()[action].scope()];
        let suspended = if !S::RANKED_READY
            && !state.active
            && !matches!(
                image.actions()[action].timing(),
                ActionTiming::Standard {
                    domain: TimingDomain::Physical,
                    ..
                }
            ) {
            state.suspended_at.or(self.current).or(Some(Tag::ZERO))
        } else {
            None
        };
        let sequence = match self.next_sequence() {
            Ok(n) => n,
            Err(e) => {
                self.release = payload;
                return Err(e);
            }
        };
        self.storage
            .parts()
            .events
            .push(Event {
                tag,
                sequence,
                target: EventTarget::Action(action),
                modal_revision: self.modal_revision,
                payload,
                suspended,
            })
            .map_err(|e| {
                if e.payload.is_some() {
                    self.release = e.payload;
                }
                ExecutionError::Capacity { resource: "events" }
            })
    }

    /// Retains routed-port payloads in the existing bounded event queue.
    pub(super) fn enqueue_route(
        &mut self,
        route: RouteIndex,
        tag: Tag,
        payload: Option<PayloadHandle>,
    ) -> Result<(), ExecutionError> {
        if self.discards_ingress(tag) {
            self.release = payload;
            return Ok(());
        }
        let sequence = match self.next_sequence() {
            Ok(sequence) => sequence,
            Err(error) => {
                self.release = payload;
                return Err(error);
            }
        };
        self.storage
            .parts()
            .events
            .push(Event {
                tag,
                sequence,
                target: EventTarget::Port(route),
                modal_revision: self.modal_revision,
                payload,
                suspended: None,
            })
            .map_err(|event| {
                self.release = event.payload;
                ExecutionError::Capacity { resource: "events" }
            })
    }
    /// Inspects one startup row or advances to the next startup table.
    pub(super) fn step_startup(
        &mut self,
        timers: bool,
        index: usize,
    ) -> Result<Option<Handoff<E::Permits>>, ExecutionError> {
        let image = self.prepared.image().enclave();

        let starts = if timers {
            image.timer_startup_actions()
        } else {
            image.startup_actions()
        };
        if let Some(start) = starts.get(index).copied() {
            self.phase = Phase::Startup(timers, index + 1);
            if !self.storage.parts().scopes[image.actions()[start.action()].scope()].active {
                return Ok(None);
            }
            self.enqueue(
                start.action(),
                Tag::new(Duration::from_nanos(start.logical_delay_nanos()), 0),
                None,
            )?;
        } else if !timers {
            self.phase = Phase::Startup(true, 0);
        } else {
            self.phase = Phase::Work;
        }

        Ok(None)
    }

    /// Applies one chosen event through the same action and reaction delivery path.
    #[inline(never)]
    pub(super) fn deliver_event(&mut self, event: Event) {
        #[cfg(feature = "diagnostics")]
        self.record_selection(crate::diagnostics::Event::Delivery {
            target: event.target,
            sequence: event.sequence,
            tag: event.tag,
        });
        #[cfg(feature = "telemetry")]
        if let Some(state) = &self.observer.0 {
            state.increment_processed_events();
        }
        let tag = event.tag;
        let image = self.prepared.image().enclave();
        match event.target {
            EventTarget::LocalPort(port) => {
                self.install_port(port, event.payload.expect("delayed publication"));
            }
            EventTarget::Port(route) => {
                let port = image.routes()[route].local_port();
                self.direct_port_inputs = false;
                let installing = event.payload.is_some();
                self.release =
                    core::mem::replace(&mut self.storage.parts().ports[port].value, event.payload);
                if installing && self.release.is_none() {
                    self.storage.mark_current_port(port);
                }
                self.phase =
                    Phase::Propagate(None, self.prepared.image().enclave().port_triggers(port));
            }
            EventTarget::Action(action) => {
                self.storage.parts().actions[action].present_at = Some(tag);
                if event.payload.is_some() {
                    self.action_cleanup = Some(match self.action_cleanup {
                        Some((first, last)) => (first.min(action), last.max(action)),
                        None => (action, action),
                    });
                }
                self.release = core::mem::replace(
                    &mut self.storage.parts().actions[action].value,
                    event.payload,
                );
                self.phase = if matches!(
                    self.prepared.image().enclave().actions()[action].timing(),
                    ActionTiming::Timer {
                        period_nanos: Some(_)
                    }
                ) {
                    Phase::Recur(action, tag)
                } else {
                    Phase::Propagate(
                        Some(action),
                        self.prepared.image().enclave().action_triggers(action),
                    )
                };
            }
            EventTarget::Reaction { reaction, input } => {
                let mut parts = self.storage.parts();
                if let Some(input) = input {
                    parts.actions[input].present_at = Some(tag);
                    self.release = parts.actions[input].value.take();
                }
                if (parts.scopes[image.reactions()[reaction].scope()].active
                    || parts.reactions[reaction].shutdown)
                    && parts.reactions[reaction].last != Some(tag)
                {
                    parts.reactions[reaction].ready = true;
                    self.index_ready(reaction);
                }
            }
        }
    }

    /// Delivers one current-tag event or selects the next work phase.
    #[inline]
    pub(super) fn step_event<R: RetainedResults<E::Permits>>(
        &mut self,
        earliest: Option<Tag>,
        extra: &mut u32,
        mut typed: Option<&mut R>,
    ) -> Result<WorkStep, ExecutionError> {
        let active = self.active_invocations() > 0;
        let can_fill = !active || self.can_fill_batch();
        let parts = self.storage.parts();
        if active {
            if !can_fill
                || parts.events.peek().is_some_and(|event| {
                    event.suspended.is_none() && Some(event.tag) <= self.current
                })
                || earliest.is_some_and(|tag| Some(tag) <= self.current)
            {
                self.finish_filling();
                return Ok(WorkStep::Idle);
            }
            return self.select_ready();
        }
        loop {
            let next = self
                .storage
                .parts()
                .events
                .peek()
                .filter(|e| e.suspended.is_none())
                .map(|e| e.tag);
            if earliest.is_some_and(|floor| {
                self.current.or(next).is_none_or(|tag| floor <= tag)
                    && next.is_none_or(|tag| floor < tag)
            }) {
                // Fused propagation and report paths return to the gated delivery boundary first.
                self.phase = Phase::Work;
                return Ok(WorkStep::Progress);
            }
            if self.current.is_none() {
                if let Some(tag) = next {
                    self.enter_tag(tag);
                }
            }
            if let Some(tag) = self.current {
                if next == Some(tag) {
                    let event = self.storage.parts().events.pop().unwrap();
                    let target = event.target;
                    self.deliver_event(event);
                    if R::CAPTURE {
                        if let (EventTarget::LocalPort(port), Some(binding)) =
                            (target, typed.as_deref_mut())
                        {
                            self.observe_accepted(binding, Accepted::Port(port, tag))?;
                        }
                    }
                    let Phase::Propagate(action, triggers) = self.phase else {
                        return Ok(WorkStep::Progress);
                    };
                    if *extra == 0 || self.release.is_some() || self.needs_lifecycle_work() {
                        return Ok(WorkStep::Progress);
                    }
                    *extra -= 1;
                    if !self.propagate(action, triggers, extra) {
                        return Ok(WorkStep::Progress);
                    }
                    self.phase = Phase::Work;
                } else {
                    return self.select_ready();
                }
            } else {
                return Ok(WorkStep::Idle);
            }
        }
    }

    /// Inserts one periodic successor from the prior timer tag.
    pub(super) fn step_recurrence(
        &mut self,
        action: ActionIndex,
        tag: Tag,
    ) -> Result<Option<Handoff<E::Permits>>, ExecutionError> {
        let image = self.prepared.image().enclave();

        if let ActionTiming::Timer {
            period_nanos: Some(period),
        } = image.actions()[action].timing()
        {
            match tag.checked_delay(Duration::from_nanos(*period)) {
                Ok(successor) => self.enqueue(action, successor, None)?,
                Err(_) if self.lifecycle.stop.is_some() => {}
                Err(_) => return Err(ExecutionError::Timing),
            }
        }
        self.phase = Phase::Propagate(
            Some(action),
            self.prepared.image().enclave().action_triggers(action),
        );

        Ok(None)
    }

    /// Marks one ready reaction per unit. Returns true when the cursor can resume ordinary work.
    #[inline]
    pub(super) fn propagate(
        &mut self,
        action: Option<ActionIndex>,
        mut triggers: &'i [LevelReactionImage],
        extra: &mut u32,
    ) -> bool {
        let reactions = self.prepared.image().enclave().reactions();
        while let Some((entry, rest)) = triggers.split_first() {
            let key = entry.reaction();
            let mut parts = self.storage.parts();
            if (S::RANKED_READY || parts.scopes[reactions[key].scope()].active)
                && parts.reactions[key].last != self.current
                && (!self.lifecycle.shutdown_started || parts.reactions[key].shutdown)
            {
                parts.reactions[key].ready = true;
                self.index_ready(key);
            }
            triggers = rest;
            if *extra == 0 {
                self.phase = Phase::Propagate(action, triggers);
                return false;
            }
            *extra -= 1;
        }
        true
    }

    /// Prepares one bounded permit unit. Issues the callback when preparation completes.
    #[inline(always)]
    pub(super) fn step_preparation(
        &mut self,
        output: &mut StepOutput<E::Permits>,
    ) -> Result<WorkResult, ExecutionError> {
        let slot = self.preparing_slot().expect("prepared lane");
        let active = self.storage.invocation_values()[slot]
            .active
            .expect("prepared row");
        let quota = if self.effects.supports_deferred() {
            let policies = self.image().local().reactions;
            let policy = &policies[active.reaction];
            match policy.deadline {
                Some(StartDeadlineImage {
                    on_miss: DeadlineMissImage::Handler(handler),
                    ..
                }) => policy
                    .deferred_operations
                    .max(policies[handler].deferred_operations),
                _ => policy.deferred_operations,
            }
        } else {
            0
        };
        let request = EffectReservation {
            slot,
            epoch: self.profile().epoch,
            sequence: active.sequence,
            reactor: self.image().enclave().reactions()[active.reaction].reactor(),
            tag: self.invocation_tag(),
            quota,
        };
        if let Some(permits) = self.effects.prepare(request)? {
            self.phase = Phase::Work;
            let slot = self.issue_invocation();
            output.emit(Handoff::Invoke { slot, permits });
            return Ok(WorkResult::Ready);
        }

        Ok(WorkResult::Progress)
    }
}
