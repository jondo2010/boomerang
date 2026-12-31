//! Check command capacity and retain device outcomes across journal rejection.

use super::*;
use boomerang_runtime_types::image::EffectContract;

impl ResultCapacity {
    /// Reserve the queue slot and sequence for one future event.
    #[inline(always)]
    fn reserve_event(&mut self) -> Result<(), ExecutionError> {
        self.events = self
            .events
            .checked_add(1)
            .ok_or(ExecutionError::Capacity { resource: "events" })?;
        self.sequences = self
            .sequences
            .checked_add(1)
            .ok_or(ExecutionError::GenerationExhausted)?;
        Ok(())
    }
}

impl<'i, S: SchedulerStorage, E: EffectPolicy> Machine<'i, S, E> {
    /// Selects the actual callback only when the deadline companion authorizes its handler.
    pub(super) fn reported_reaction(
        &self,
        selected: ReactionIndex,
        actual: ActualInvocation,
    ) -> Result<ReactionIndex, ExecutionError> {
        Ok(match actual {
            ActualInvocation::Handler(handler) | ActualInvocation::HandlerFailed(handler) => {
                match self.prepared.image().local().reactions[selected].deadline {
                    Some(StartDeadlineImage {
                        on_miss: DeadlineMissImage::Handler(expected),
                        ..
                    }) if expected == handler => handler,
                    _ => return Err(ExecutionError::Invocation),
                }
            }
            _ => selected,
        })
    }

    /// Retains the direct physical outcome before journal validation. Returns whether this reactor has failed or unknown effects.
    pub(super) fn record_direct_outcome(
        &mut self,
        actual: ReactionIndex,
        outcome: OutputOutcome,
        skipped: bool,
    ) -> Result<bool, ExecutionError> {
        let reaction = &self.prepared.image().enclave().reactions()[actual];
        let mut parts = self.storage.parts();
        let state = &mut parts.reactors[reaction.reactor()];
        match outcome {
            OutputOutcome::Direct(DirectOutcome::Committed) => {
                state.commitments = state
                    .commitments
                    .checked_add(1)
                    .ok_or(ExecutionError::Effect)?
            }
            OutputOutcome::Direct(DirectOutcome::Failed) => state.effect_failed = true,
            OutputOutcome::Direct(DirectOutcome::Unknown) => state.effect_unknown = true,
            OutputOutcome::NotReported if reaction.external_effect() && !skipped => {
                state.effect_unknown = true
            }
            OutputOutcome::Unsupervised
                if reaction.effect_contract() == Some(EffectContract::Supervised) && !skipped =>
            {
                state.effect_unknown = true
            }
            _ => {}
        }

        Ok(state.effect_failed || state.effect_unknown)
    }

    /// Rejects oversized journal spans before any command scan.
    pub(super) fn check_journal_capacity(&mut self, length: usize) -> Result<(), ExecutionError> {
        let limit = self
            .prepared
            .image()
            .local()
            .capacities
            .commands_per_invocation as usize;
        if !self.storage.parts().commands.reserve_report(length, limit) {
            self.failure.get_or_insert(ExecutionError::Capacity {
                resource: "invocation journal",
            });
            return Err(self.failure.unwrap());
        }

        Ok(())
    }

    /// Reports whether generated bindings can stage directly in this machine's command journal.
    pub(crate) fn can_stage_result(&mut self) -> bool {
        if self.applying_slot().is_some() {
            return false;
        }
        let journal = self.storage.parts().commands;
        journal.is_empty() && journal.supports_effect_plans()
    }

    /// Enables retained result publication only for the exclusive application-owned path.
    pub(crate) fn can_retain_typed_result(&self) -> bool {
        self.retained_result_supported
    }

    /// Checks whether preparation transferred any unpublished ownership.
    pub(crate) fn has_provisional_commands(&mut self) -> bool {
        self.applying_slot().is_none() && !self.storage.parts().commands.is_empty()
    }

    /// Reports how many ordered effects the worker planned during validation.
    pub(crate) fn provisional_count(&mut self) -> usize {
        self.storage.parts().commands.len()
    }

    /// Transfers a materialized command only when it matches the validated effect and epoch.
    pub(crate) fn stage_command(&mut self, index: usize, command: Command) -> Result<(), Command> {
        if command
            .payload_epoch()
            .is_some_and(|epoch| epoch != self.profile().epoch)
        {
            return Err(command);
        }
        self.storage.parts().commands.fill_effect(index, command)
    }

    /// Returns a provisional command for release after rejection.
    pub(crate) fn take_rejected_command(&mut self) -> Option<Command> {
        debug_assert!(self.applying_slot().is_none());
        self.storage.parts().commands.cancel_provisional()
    }

    /// Validates command-backed output before moving its payload handles.
    pub(super) fn validate_journal(
        &mut self,
        selected: ReactionIndex,
        actual: ReactionIndex,
        tag: Tag,
        skipped: bool,
        commands: &[Option<Command>],
        checked: Option<&crate::sched::modes::TransitionCheck>,
    ) -> Result<ResultCapacity, ExecutionError> {
        // A read-only callback has no effects to preview or events to reserve.
        // Preserve the ownership check even when the incoming journal is empty.
        if commands.is_empty() && self.storage.parts().commands.is_empty() {
            return Ok(ResultCapacity::default());
        }
        let mut effects = commands.iter().flatten();
        self.validate_effects((selected, tag), actual, skipped, false, checked, || {
            Ok(effects
                .next()
                .map(|command| (command.effect(), command.payload_epoch())))
        })
    }

    /// Checks a sole port write from a logical body against its compiled destinations.
    pub(crate) fn preflight_local_port(
        &self,
        reaction: ReactionIndex,
        port: PortIndex,
    ) -> Result<PortIndex, ExecutionError> {
        debug_assert!(self.can_retain_typed_result());
        // Construction verified the backing capacity. This receipt occupies no journal slot.
        if self.image().local().capacities.commands_per_invocation == 0 {
            return Err(ExecutionError::Capacity {
                resource: "invocation journal",
            });
        }
        if !self.declares_port(reaction, port) {
            return Err(ExecutionError::Invocation);
        }
        // A local port write consumes neither an event slot nor a publication sequence.
        Ok(port)
    }

    /// Reserves the remaining commands after a validated leading local port write.
    pub(crate) fn preflight_port_suffix(
        &mut self,
        reaction: ReactionIndex,
        effects: &mut impl ExactSizeIterator<Item = CommandEffect>,
    ) -> Result<ResultPlan, ExecutionError> {
        self.check_journal_capacity(1 + effects.len())?;
        self.validate_effects(
            (reaction, self.invocation_tag()),
            reaction,
            false,
            true,
            None,
            || Ok(effects.next().map(|effect| (effect, None))),
        )
        .map(ResultPlan::Journal)
    }

    /// Checks a generated result before the binding converts any concrete output to a handle.
    pub(crate) fn preflight_result(
        &mut self,
        (selected, tag): (ReactionIndex, Tag),
        actual: ActualInvocation,
        ordered: bool,
        store_plan: bool,
        effects: &mut dyn ExactSizeIterator<Item = CommandEffect>,
        checked: Option<&crate::sched::modes::TransitionCheck>,
    ) -> Result<Option<ResultCapacity>, ExecutionError> {
        self.check_journal_capacity(effects.len())?;
        let reaction = self.reported_reaction(selected, actual)?;
        // The journal has already checked the complete report against its policy.
        let mut remaining = effects.len();
        let mut next_effect = || {
            let effect = effects.next();
            if effect.is_some() {
                remaining = remaining.checked_sub(1).ok_or(ExecutionError::Capacity {
                    resource: "invocation journal",
                })?;
            }
            Ok(effect)
        };
        if ordered {
            let capacity = self.validate_effects(
                (selected, tag),
                reaction,
                actual == ActualInvocation::Skipped,
                store_plan,
                checked,
                || Ok(next_effect()?.map(|effect| (effect, None))),
            )?;
            return Ok(store_plan.then_some(capacity));
        } else {
            // Earlier batch lanes can change scope, queue, and lifecycle state before import.
            while let Some(effect) = next_effect()? {
                if actual == ActualInvocation::Skipped || !self.effect_declared(reaction, effect) {
                    return Err(ExecutionError::Invocation);
                }
            }
        }
        Ok(None)
    }

    /// Checks whether the reaction declares this port as an output.
    #[inline(always)]
    fn declares_port(&self, reaction: ReactionIndex, port: PortIndex) -> bool {
        match self.image().enclave().reaction_effect_ports(reaction) {
            [only] => *only == port,
            ports => ports.binary_search(&port).is_ok(),
        }
    }

    /// Checks immutable callback declarations before state-dependent validation.
    #[inline]
    fn effect_declared(&self, actual: ReactionIndex, effect: CommandEffect) -> bool {
        let image = self.prepared.image().enclave();
        match effect {
            CommandEffect::Stop(_) => true,
            #[cfg(feature = "replay")]
            CommandEffect::WakeAt { action, .. } => image
                .reaction_actions(actual)
                .binary_search(&action)
                .is_ok(),
            CommandEffect::Schedule { action, .. } => image
                .reaction_actions(actual)
                .binary_search(&action)
                .is_ok(),
            CommandEffect::SetPort(port) => self.declares_port(actual, port),
            CommandEffect::Mode(effect) => image.reactions()[actual].mode_effect() == Some(effect),
        }
    }

    /// Checks callback effects against scheduler state and computes the required capacity.
    fn validate_effects(
        &mut self,
        (selected, tag): (ReactionIndex, Tag),
        actual: ReactionIndex,
        skipped: bool,
        store_plan: bool,
        checked: Option<&crate::sched::modes::TransitionCheck>,
        mut next: impl FnMut() -> Result<
            Option<(CommandEffect, Option<crate::time::ExecutionEpoch>)>,
            ExecutionError,
        >,
    ) -> Result<ResultCapacity, ExecutionError> {
        if !self.storage.parts().commands.is_empty() {
            return Err(ExecutionError::Invocation);
        }
        let mut capacity = ResultCapacity::default();
        let initial_events = self.storage.parts().events.len();
        let mut modal = self.image().enclave().reactions()[actual]
            .mode_effect()
            .map(|effect| crate::sched::modes::ModalPreview::new(effect, initial_events));
        let mut local_stop =
            !self.lifecycle.abort && !self.lifecycle.delegated && !self.profile().physical_mapping;
        while let Some((effect, epoch)) = next()? {
            let mut resolved = None;
            if skipped {
                return Err(ExecutionError::Invocation);
            }
            // Idle completion accepts a declared schedule and discards its delivery.
            // An explicit stop still rejects new work in the shutdown report.
            if self.lifecycle.shutdown_started
                && match effect {
                    CommandEffect::Mode(_) => true,
                    CommandEffect::Schedule { .. } => !self.lifecycle.idle_stop,
                    #[cfg(feature = "replay")]
                    CommandEffect::WakeAt { .. } => !self.lifecycle.idle_stop,
                    _ => false,
                }
            {
                return Err(ExecutionError::Invocation);
            }

            if epoch.is_some_and(|epoch| epoch != self.prepared.profile().epoch) {
                return Err(ExecutionError::StaleIdentity);
            }
            if !self.effect_declared(actual, effect) {
                return Err(ExecutionError::Invocation);
            }
            match effect {
                CommandEffect::Stop(StopRequest::Graceful { delay }) if local_stop => {
                    let mut candidate = self.stop_base(delay)?;
                    for row in self.storage.reactor_values().values() {
                        if let Some(bound) = row.finality {
                            candidate = crate::sched::admission::after_bound(candidate, bound)
                                .map_err(|_| ExecutionError::Timing)?;
                        }
                    }
                }
                CommandEffect::Stop(StopRequest::Abort) => local_stop = false,
                CommandEffect::Stop(_) => {}
                #[cfg(feature = "replay")]
                CommandEffect::WakeAt {
                    action,
                    tag: target,
                } => {
                    let image = self.image().enclave();
                    let row = &image.actions()[action];
                    if modal.is_some()
                        || image.scopes()[row.scope()].parent().is_some()
                        || !matches!(
                            row.timing(),
                            ActionTiming::Standard {
                                domain: TimingDomain::Logical,
                                min_delay_nanos: 0
                            }
                        )
                        || target <= tag
                    {
                        return Err(ExecutionError::Invocation);
                    }
                    if !self.discards_scheduled(target) {
                        capacity.reserve_event()?;
                    }
                }
                CommandEffect::Schedule { action, delay } => {
                    // A peer failure after acceptance suppresses authored stops during local publication.
                    // Reserve the suffix that can still run under the existing stop boundary.
                    if let Some(modal) = &mut modal {
                        let lifecycle = &self.lifecycle;
                        modal.schedule(
                            self.prepared.image().enclave(),
                            &self.storage.parts(),
                            action,
                            tag,
                            delay,
                            |target| {
                                lifecycle.shutdown_started
                                    || lifecycle.abort
                                    || lifecycle.excludes(target)
                            },
                        )?;
                    } else {
                        let target = self
                            .scheduled_tag(action, tag, delay)
                            .map_err(|_| ExecutionError::Invocation)?;
                        resolved = Some(target);
                        if !self.discards_scheduled(target) {
                            capacity.reserve_event()?;
                        }
                    }
                }
                CommandEffect::SetPort(port) => {
                    let image = self.prepared.image().enclave();
                    for (input, ns) in self.prepared.image().delayed_outputs(port) {
                        let target = tag
                            .checked_delay(Duration::from_nanos(ns))
                            .map_err(|_| ExecutionError::Timing)?;
                        if self.discards_scheduled(target) {
                            continue;
                        }
                        if let Some(modal) = &mut modal {
                            modal.delayed_port(image, &self.storage.parts(), input, tag, target)?;
                        } else {
                            capacity.reserve_event()?;
                        }
                    }
                    for route in image.routes().values().filter(|route| {
                        route.direction()
                            == boomerang_runtime_types::image::RouteDirection::Outbound
                            && route.local_port() == port
                    }) {
                        if route.timing_domain() == TimingDomain::Logical {
                            crate::sched::routes::logical_tag(tag, route.delay_nanos())?;
                        }
                        capacity.sequences = capacity
                            .sequences
                            .checked_add(1)
                            .ok_or(ExecutionError::GenerationExhausted)?;
                    }
                }
                CommandEffect::Mode(_) => {
                    let modal = modal.as_mut().expect("declared modal effect");
                    if let Some(check) = checked {
                        modal.apply_transition(check)?;
                    } else {
                        modal.transition(
                            self.prepared.image(),
                            &self.storage.parts(),
                            selected,
                            tag,
                            self.modal_revision,
                        )?;
                    }
                }
            }
            if store_plan && !self.storage.parts().commands.plan_at(effect, resolved) {
                return Err(ExecutionError::Capacity {
                    resource: "invocation journal",
                });
            }
        }
        if let Some(modal) = modal {
            (capacity.events, capacity.recycled) = modal.reservation(initial_events);
            capacity.sequences = capacity
                .sequences
                .checked_add(modal.created())
                .ok_or(ExecutionError::GenerationExhausted)?;
        }
        let queue = self.storage.parts().events;
        if !queue.reserve_events(capacity.events) {
            return Err(ExecutionError::Capacity { resource: "events" });
        }
        if self.sequence.checked_add(capacity.sequences).is_none() {
            return Err(ExecutionError::GenerationExhausted);
        }
        Ok(capacity)
    }
}
#[cfg(feature = "deferred-effects")]
impl<S: SchedulerStorage, const N: usize, const A: usize, const B: usize>
    Machine<'_, S, crate::sched::effects::BoundedDeferred<N, A, B>>
{
    /// Abort and failure keep ingress closed even if route cleanup restarts.
    fn check_effect_ingress(&self) -> Result<(), ExecutionError> {
        if self.lifecycle.abort
            || self.failure.is_some()
            || matches!(
                self.lifecycle.stage,
                ShutdownStage::Finality(_)
                    | ShutdownStage::RouteFinality(_)
                    | ShutdownStage::RouteSettlement(_)
                    | ShutdownStage::Done
            )
        {
            return Err(ExecutionError::StaleIdentity);
        }
        Ok(())
    }

    /// Queues one bounded deferred-operation outcome for later owner maintenance.
    ///
    /// Operation identity checks reject stale epochs and generations.
    /// Returns `StaleIdentity` after terminal settlement closes driver ingress.
    /// Accepted evidence restarts ingress coordination; the machine retains protocol or capacity failures without discarding known commitments.
    pub fn acknowledge(
        &mut self,
        operation: crate::storage::OperationId,
        outcome: DeferredOutcome,
    ) -> Result<(), ExecutionError> {
        self.check_effect_ingress()?;
        let result = self.effects.acknowledge(operation, outcome);
        self.boundary.restart_ingress();
        if let Err(error) = result {
            if error != ExecutionError::StaleIdentity {
                self.failure.get_or_insert(error);
            }
        }
        result
    }
    /// Applies a driver timeout to the identified operation without waiting for another logical event.
    ///
    /// The ledger preserves any known terminal outcome and marks an otherwise unresolved commitment unknown.
    /// A non-stale failure enters the machine's retained failure accounting.
    /// Returns `StaleIdentity` after terminal settlement closes driver ingress.
    pub fn operation_timeout(
        &mut self,
        operation: crate::storage::OperationId,
    ) -> Result<(), ExecutionError> {
        self.check_effect_ingress()?;
        let result = self.effects.timeout(operation);
        if let Err(error) = result {
            if error != ExecutionError::StaleIdentity {
                self.failure.get_or_insert(error);
            }
        }
        result
    }
}
