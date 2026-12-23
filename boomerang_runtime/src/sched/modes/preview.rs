//! Read-only queue and scope projection for a callback's declared mode transition.
//!
//! A reaction can repeat its single declared transition. At one invocation tag its projected
//! scope flags stay stable after the first switch. Counts suffice for repeated resets.

use super::*;
use core::time::Duration;

/// Queue obligations across the journal's successive commands.
pub(crate) struct ModalPreview {
    /// Transition that the callback declares.
    effect: ModeEffectImage,
    /// Number of switches already projected in journal order.
    transitions: u64,
    /// Projected number of queued events.
    occupied: usize,
    /// Highest occupancy reached during the projection.
    peak: usize,
    /// Total insertions, including events that later resets remove.
    created: u64,
    /// Events that the next reset removes.
    resettable: usize,
    /// First history error to report if another switch follows.
    history_error: Option<ExecutionError>,
}

impl ModalPreview {
    /// Starts a projection at the queue's current occupancy.
    pub fn new(effect: ModeEffectImage, occupied: usize) -> Self {
        Self {
            effect,
            transitions: 0,
            occupied,
            peak: occupied,
            created: 0,
            resettable: 0,
            history_error: None,
        }
    }

    /// Initial reservation and subsequent insertions funded by slots that resets release.
    pub fn reservation(&self, initial: usize) -> (usize, u64) {
        let extra = self.peak - initial;
        (extra, self.created - extra as u64)
    }

    /// Returns the total insertions that require sequence numbers.
    pub fn created(&self) -> u64 {
        self.created
    }

    /// Computes the scope state after the declared transition without changing scheduler state.
    fn scope<Q: EventQueue + ?Sized, J: CommandJournal + ?Sized>(
        &self,
        image: &EnclaveImageView<'_>,
        parts: &StorageParts<'_, Q, J>,
        scope: ScopeIndex,
        now: Tag,
    ) -> ScopeState {
        let mut projection = ScopeProjection::new(scope);
        loop {
            if let Some(state) = projection.step(self.effect, image, parts, now) {
                return state;
            }
        }
    }

    /// Records a schedule at its actual position, including the frozen time of its projected scope.
    pub fn schedule<Q: EventQueue + ?Sized, J: CommandJournal + ?Sized>(
        &mut self,
        image: &EnclaveImageView<'_>,
        parts: &StorageParts<'_, Q, J>,
        action: ActionIndex,
        now: Tag,
        delay: Duration,
        discard: impl FnOnce(Tag) -> bool,
    ) -> Result<(), ExecutionError> {
        let row = &image.actions()[action];
        let projected = self.scope(image, parts, row.scope(), now);
        let scope = if self.transitions == 0 {
            &parts.scopes[row.scope()]
        } else {
            &projected
        };
        let tag = scheduled_tag(row.timing(), scope, now, delay)
            .map_err(|_| ExecutionError::Invocation)?;
        if !discard(tag) {
            let suspended = if scope.active {
                None
            } else {
                scope.suspended_at.or(Some(now))
            };
            self.insert(
                image,
                EventTarget::Action(action),
                tag,
                suspended,
                &projected,
                now,
            )?;
        }
        Ok(())
    }

    /// Include a delayed publication in the same reset and history projection as actions.
    pub fn delayed_port<Q: EventQueue + ?Sized, J: CommandJournal + ?Sized>(
        &mut self,
        image: &EnclaveImageView<'_>,
        parts: &StorageParts<'_, Q, J>,
        port: PortIndex,
        now: Tag,
        tag: Tag,
    ) -> Result<(), ExecutionError> {
        let index = image.ports()[port].scope();
        let projected = self.scope(image, parts, index, now);
        let scope = if self.transitions == 0 {
            &parts.scopes[index]
        } else {
            &projected
        };
        let suspended = (!scope.active).then_some(scope.suspended_at.unwrap_or(now));
        self.insert(
            image,
            EventTarget::LocalPort(port),
            tag,
            suspended,
            &projected,
            now,
        )
    }

    /// Tracks the disposition of a new event if another mode command follows it.
    fn insert(
        &mut self,
        image: &EnclaveImageView<'_>,
        target: EventTarget,
        tag: Tag,
        suspended: Option<Tag>,
        projected: &ScopeState,
        now: Tag,
    ) -> Result<(), ExecutionError> {
        self.occupied = self
            .occupied
            .checked_add(1)
            .ok_or(ExecutionError::Capacity { resource: "events" })?;
        self.peak = self.peak.max(self.occupied);
        self.created = self
            .created
            .checked_add(1)
            .ok_or(ExecutionError::GenerationExhausted)?;
        match event_change(image, target, tag, suspended, projected, now) {
            Ok(EventChange::Discard) => self.resettable += 1,
            Err(error) => {
                self.history_error.get_or_insert(error);
            }
            _ => {}
        }
        Ok(())
    }

    /// Projects one switch without removing queue entries or acquiring payload ownership.
    pub fn transition<Q: EventQueue + ?Sized, J: CommandJournal + ?Sized>(
        &mut self,
        view: &LocalScheduleView<'_>,
        parts: &StorageParts<'_, Q, J>,
        reaction: ReactionIndex,
        now: Tag,
        revision: u64,
    ) -> Result<(), ExecutionError> {
        let mut check = TransitionCheck::new(self.effect, reaction, now, revision);
        if self.transitions != 0 {
            check.stage = CheckStage::Timers(0);
        }
        while !check.step(view, parts) {}
        self.apply_transition(&check)
    }

    /// Applies the checked reset and creation counts to projected queue usage.
    pub fn apply_transition(&mut self, check: &TransitionCheck) -> Result<(), ExecutionError> {
        debug_assert_eq!(self.effect, check.effect);
        debug_assert!(matches!(check.stage, CheckStage::Done));
        let first = self.transitions == 0;
        self.transitions = self
            .transitions
            .checked_add(1)
            .ok_or(ExecutionError::GenerationExhausted)?;
        check
            .revision
            .checked_add(self.transitions)
            .ok_or(ExecutionError::GenerationExhausted)?;
        if first {
            self.resettable += check.existing?;
        }
        if let Some(error) = self.history_error.take() {
            return Err(error);
        }
        self.occupied -= core::mem::take(&mut self.resettable);
        let entries = if first { check.first? } else { check.repeat? };
        self.occupied = self
            .occupied
            .checked_add(entries.count)
            .ok_or(ExecutionError::Capacity { resource: "events" })?;
        self.peak = self.peak.max(self.occupied);
        self.created = self
            .created
            .checked_add(entries.count as u64)
            .ok_or(ExecutionError::GenerationExhausted)?;
        self.resettable = entries.resettable;
        Ok(())
    }
}

/// Projects one scope with one ancestor inspection per step.
struct ScopeProjection {
    /// Scope whose new state the caller needs.
    scope: ScopeIndex,
    /// Next scope to inspect on the path to the root.
    ancestor: Option<ScopeIndex>,
    /// Mode and ancestor under examination for a nested reset.
    nested: Option<(ModeIndex, ScopeIndex)>,
    /// Whether all inspected mode selections permit execution.
    active: bool,
    /// Whether a reset includes this scope.
    reset: bool,
}

impl ScopeProjection {
    /// Starts the ancestor walk at the requested scope.
    fn new(scope: ScopeIndex) -> Self {
        Self {
            scope,
            ancestor: Some(scope),
            nested: None,
            active: true,
            reset: false,
        }
    }

    /// Inspects one ancestor and returns the projected state when both walks finish.
    fn step<Q: EventQueue + ?Sized, J: CommandJournal + ?Sized>(
        &mut self,
        effect: ModeEffectImage,
        image: &EnclaveImageView<'_>,
        parts: &StorageParts<'_, Q, J>,
        now: Tag,
    ) -> Option<ScopeState> {
        let target = &image.modes()[effect.target];
        let reset = effect.transition == TransitionKind::Reset;
        if let Some((mode, node)) = self.nested {
            let reactor = image.modes()[mode].reactor();
            if node == target.scope() {
                self.active &= image.reactors()[reactor].initial_mode() == Some(mode);
                self.nested = None;
            } else if let Some(parent) = image.scopes()[node].parent() {
                self.nested = Some((mode, parent));
            } else {
                self.active &= parts.reactors[reactor].mode == Some(mode);
                self.nested = None;
            }
        } else if let Some(node) = self.ancestor {
            let row = &image.scopes()[node];
            self.ancestor = row.parent();
            self.reset |= reset && node == target.scope();
            if let Some(mode) = row.mode() {
                let reactor = image.modes()[mode].reactor();
                if reactor == target.reactor() {
                    self.active &= effect.target == mode;
                } else if reset {
                    self.nested = Some((mode, image.reactors()[reactor].root_scope()));
                } else {
                    self.active &= parts.reactors[reactor].mode == Some(mode);
                }
            }
        }
        if self.ancestor.is_none() && self.nested.is_none() {
            Some(scope_after(
                &parts.scopes[self.scope],
                self.active,
                self.reset,
                now,
            ))
        } else {
            None
        }
    }
}

/// Next operation in the transition check.
enum CheckStage {
    /// Check finality of the target mode's reactor.
    Owner,
    /// Check the next dependent reactor for finality.
    Dependants(usize),
    /// Project the next queued event under the transition.
    Events(usize),
    /// Count the next eligible timer startup.
    Timers(usize),
    /// Count the next reset reaction.
    Resets(usize),
    /// Count the next first-entry startup reaction.
    Startups(usize),
    /// The caller can consume the check result.
    Done,
}

/// Queue insertions for one projected switch.
#[derive(Clone, Copy, Default)]
struct Creations {
    /// Total new events.
    count: usize,
    /// New events that a subsequent reset removes.
    resettable: usize,
}

/// Read-only work shared by all mode commands in one returned journal.
///
/// The queue and scope state stay fixed during this check. Schedule commands in
/// the journal account for their additional obligations separately.
pub(crate) struct TransitionCheck {
    /// Mode switch declared by the callback.
    effect: ModeEffectImage,
    /// Reaction whose dependants need finality checks.
    reaction: ReactionIndex,
    /// Invocation time for finality and event calculations.
    tag: Tag,
    /// Modal revision before the first switch.
    revision: u64,
    /// Next validation operation and its cursor.
    stage: CheckStage,
    /// Suspended ancestor walk for the current entry.
    projection: Option<ScopeProjection>,
    /// Number of existing events to discard or a validation failure.
    existing: Result<usize, ExecutionError>,
    /// Event creation result for the first switch in the journal.
    first: Result<Creations, ExecutionError>,
    /// Event creation result for later switches at this tag.
    repeat: Result<Creations, ExecutionError>,
}

impl TransitionCheck {
    /// Starts validation with the target reactor's finality.
    pub fn new(effect: ModeEffectImage, reaction: ReactionIndex, tag: Tag, revision: u64) -> Self {
        Self {
            effect,
            reaction,
            tag,
            revision,
            stage: CheckStage::Owner,
            projection: None,
            existing: Ok(0),
            first: Ok(Creations::default()),
            repeat: Ok(Creations::default()),
        }
    }

    /// Returns whether the check reached a result, including early failure.
    pub fn is_done(&self) -> bool {
        matches!(self.stage, CheckStage::Done)
    }

    /// Inspects at most one dependant, queued event, lifecycle entry, or ancestor.
    pub fn step<Q: EventQueue + ?Sized, J: CommandJournal + ?Sized>(
        &mut self,
        view: &LocalScheduleView<'_>,
        parts: &StorageParts<'_, Q, J>,
    ) -> bool {
        let image = view.enclave();
        let target = &image.modes()[self.effect.target];
        let finalized = |reactor| {
            parts.reactors[reactor]
                .finality
                .is_some_and(|bound| bound.covers(self.tag))
        };
        match self.stage {
            CheckStage::Owner => {
                self.stage = CheckStage::Dependants(0);
                if finalized(target.reactor()) {
                    self.existing = Err(ExecutionError::Invocation);
                }
            }
            CheckStage::Dependants(index) => {
                if let Some(reactor) = view.reaction_dependants(self.reaction).get(index) {
                    self.stage = CheckStage::Dependants(index + 1);
                    if finalized(*reactor) {
                        self.existing = Err(ExecutionError::Invocation);
                    }
                } else {
                    self.stage = CheckStage::Events(0);
                }
            }
            CheckStage::Events(index) => {
                let Some(event) = parts.events.at(index) else {
                    self.stage = CheckStage::Timers(0);
                    return false;
                };
                if self.revision.checked_add(1) != Some(event.modal_revision) {
                    let Some(scope) = self.project(image, parts, event.target.scope(image)) else {
                        return false;
                    };
                    match event_change(
                        image,
                        event.target,
                        event.tag,
                        event.suspended,
                        &scope,
                        self.tag,
                    ) {
                        Ok(EventChange::Discard) => *self.existing.as_mut().unwrap() += 1,
                        Ok(_) => {}
                        Err(error) => self.existing = Err(error),
                    }
                }
                self.stage = CheckStage::Events(index + 1);
            }
            CheckStage::Timers(index) => {
                let Some(timer) = image.scope_timer_startups(target.scope()).get(index) else {
                    self.stage = CheckStage::Resets(0);
                    return false;
                };
                if self.is_reset() || !parts.modes[self.effect.target].entered {
                    let scope = image.actions()[timer.action()].scope();
                    let Some(scope) = self.project(image, parts, scope) else {
                        return false;
                    };
                    self.account(Entry::Timer(*timer), scope, parts, image);
                }
                self.stage = CheckStage::Timers(index + 1);
            }
            CheckStage::Resets(index) => {
                let Some(entry) = image.scope_reset_reactions(target.scope()).get(index) else {
                    self.stage = CheckStage::Startups(0);
                    return false;
                };
                if self.is_reset() {
                    let scope = image.reactions()[entry.reaction()].scope();
                    let Some(scope) = self.project(image, parts, scope) else {
                        return false;
                    };
                    self.account(Entry::Reset(*entry), scope, parts, image);
                }
                self.stage = CheckStage::Resets(index + 1);
            }
            CheckStage::Startups(index) => {
                let Some(entry) = image.scope_startup_reactions(target.scope()).get(index) else {
                    self.stage = CheckStage::Done;
                    return true;
                };
                if !parts.modes[self.effect.target].entered {
                    let scope = image.reactions()[entry.reaction().reaction()].scope();
                    let Some(scope) = self.project(image, parts, scope) else {
                        return false;
                    };
                    self.account(Entry::Startup(*entry), scope, parts, image);
                }
                self.stage = CheckStage::Startups(index + 1);
            }
            CheckStage::Done => return true,
        }
        if self.existing.is_err() {
            self.stage = CheckStage::Done;
            return true;
        }
        false
    }

    /// Returns whether the transition resets the target scope.
    fn is_reset(&self) -> bool {
        self.effect.transition == TransitionKind::Reset
    }

    /// Advances the retained ancestor walk for one event or lifecycle entry.
    fn project<Q: EventQueue + ?Sized, J: CommandJournal + ?Sized>(
        &mut self,
        image: &EnclaveImageView<'_>,
        parts: &StorageParts<'_, Q, J>,
        scope: ScopeIndex,
    ) -> Option<ScopeState> {
        let projection = self
            .projection
            .get_or_insert_with(|| ScopeProjection::new(scope));
        let state = projection.step(self.effect, image, parts, self.tag)?;
        self.projection = None;
        Some(state)
    }

    /// Counts the entry for the first switch and any repeated resets.
    fn account<Q: EventQueue + ?Sized, J: CommandJournal + ?Sized>(
        &mut self,
        entry: Entry,
        scope: ScopeState,
        parts: &StorageParts<'_, Q, J>,
        image: &EnclaveImageView<'_>,
    ) {
        fn add(
            total: &mut Result<Creations, ExecutionError>,
            entry: Result<Option<bool>, ExecutionError>,
        ) {
            let Ok(counts) = total else { return };
            match entry {
                Ok(Some(resettable)) => {
                    counts.count += 1;
                    counts.resettable += usize::from(resettable);
                }
                Ok(None) => {}
                Err(error) => *total = Err(error),
            }
        }
        let reset = self.is_reset();
        let first_entry = !parts.modes[self.effect.target].entered;
        let another = reset && !matches!(entry, Entry::Startup(_));
        let created = entry
            .create(self.tag, reset, first_entry, |_| scope.active)
            .and_then(|created| {
                created
                    .map(|(target, tag)| {
                        event_change(image, target, tag, None, &scope, self.tag)
                            .map(|change| matches!(change, EventChange::Discard))
                    })
                    .transpose()
            });
        add(&mut self.first, created);
        if another {
            add(&mut self.repeat, created);
        }
    }
}
