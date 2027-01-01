//! Resumable reset and history maintenance over compiled modal relationships.
//!
//! The machine starts this cursor during initial scope activation or after a validated mode command.
//! A reset transition cancels retained logical work in the reset subtree and restores nested reactor mode selections.
//! It also creates the declared reset, startup, and timer work required by the resulting active scopes.
//! A history transition instead retains dormant logical events and their residual duration and microsteps.
//! Physical action timestamps retain their physical meaning while a scope is inactive.
//!
//! Each cursor operation inspects one bounded row, relationship, or event.
//! Event adjustment can span removal and reinsertion, so the cursor retains the removed event and its payload ownership.
//! Cancellation returns any retained payload to the machine's explicit release path.
//! The machine handles maintenance results; this module never invokes startup or reaction callbacks itself.
//!
//! Modes belong to reactor instances, while scope ancestry can include nested reactors.
//! Reaction eligibility follows the active scope flags rather than removal of the compiled reaction definition.
//! History resumes retained logical action and timer work; reset restores the declared initial modal state and restart work.
//! This is a change in logical execution, not rollback of application device commitments.
//! Canonical table continuations retain owning TinyMap key iterators.
//! Exhaustion completes traversal without retaining a table borrow.
//! Packed slice offsets and mutable heap positions retain `usize`.

use super::work::*;
use crate::storage::scheduler::{CommandJournal, EventQueue, StorageParts};
use crate::{error::ExecutionError, storage::PayloadHandle, time::Tag};
use boomerang_runtime_types::image::*;
use tinymap::Keys;

mod preview;
pub(crate) use preview::{ModalPreview, TransitionCheck};

#[cfg(test)]
mod test;

/// The modal cursor's resumable program over compiled domains and relationships.
///
/// A position scans a complete source table and applies its membership checks during that scan.
/// The dedicated reinsertion stage keeps a removed event accountable across separate heap operations.
enum Stage {
    /// Check one projected reactor before any modal state change.
    Validate(
        #[doc = "Next position in the invoking reaction's affected-reactor projection."] usize,
    ),
    /// Apply the declared mode selection to its owning reactor.
    Switch,
    /// Restore descendant reactor modes for a reset transition.
    Children(
        #[doc = "Remaining reactor rows to inspect for descendant membership."] Keys<ReactorIndex>,
        #[doc = "Next ancestor scope in the descendant membership check."] Option<ScopeIndex>,
    ),
    /// Compute one scope's activation and reset flags through its ancestors.
    Flags(
        #[doc = "Remaining scope rows."] Keys<ScopeIndex>,
        #[doc = "Next ancestor whose activation constraints require inspection."]
        Option<ScopeIndex>,
        #[doc = "All inspected ancestors permit activation."] bool,
        #[doc = "An inspected ancestor belongs to the reset subtree."] bool,
    ),
    /// Inspect one queued event for reset, suspension, or resumption.
    Events(#[doc = "Next queued event index to inspect."] usize),
    /// Return the temporarily owned event to the canonical queue.
    Reinsert,
    /// Release a current action value in an inactive or reset scope.
    Actions(#[doc = "Remaining action rows to inspect."] Keys<ActionIndex>),
    /// Clear one reaction whose scope no longer permits execution.
    Ready(#[doc = "Remaining reaction rows to inspect."] Keys<ReactionIndex>),
    /// Create one timer startup required by the selected transition.
    Timers(#[doc = "Next declared timer startup index to inspect."] usize),
    /// Create one declared reset reaction for the active reset scope.
    Reset(#[doc = "Next declared reset reaction index to inspect."] usize),
    /// Create one declared first-entry startup reaction.
    Startup(#[doc = "Next declared startup reaction index to inspect."] usize),
    /// Complete modal maintenance without further work.
    Done,
}

/// One compiled creation entry shared by transition preflight and bounded publication.
enum Entry {
    /// Timer that starts on reset or first entry.
    Timer(TimerStartupImage),
    /// Reaction that runs on reset.
    Reset(LevelReactionImage),
    /// Reaction that receives its startup action on first entry.
    Startup(LifecycleReactionImage),
}

impl Entry {
    /// Computes the target and tag if this transition activates the entry.
    fn create(
        self,
        now: Tag,
        reset: bool,
        first_entry: bool,
        active: impl FnOnce(ActionIndex) -> bool,
    ) -> Result<Option<(EventTarget, Tag)>, ExecutionError> {
        let (target, delay) = match self {
            Self::Timer(entry) if (reset || first_entry) && active(entry.action()) => (
                EventTarget::Action(entry.action()),
                entry.logical_delay_nanos(),
            ),
            Self::Reset(entry) if reset => (
                EventTarget::Reaction {
                    reaction: entry.reaction(),
                    input: None,
                },
                0,
            ),
            Self::Startup(entry) if first_entry => (
                EventTarget::Reaction {
                    reaction: entry.reaction().reaction(),
                    input: Some(entry.action()),
                },
                0,
            ),
            _ => return Ok(None),
        };
        let tag = now
            .checked_delay(core::time::Duration::from_nanos(delay))
            .map_err(|_| ExecutionError::Timing)?;
        Ok(Some((target, tag)))
    }
}

/// One cursor result consumed by the machine's modal work helper.
///
/// The cursor changes scope bookkeeping directly but returns queue insertions, event reinsertion, and payload release as owned work.
/// No result authorizes an application callback inside the modal cursor.
pub(crate) enum ModalStep {
    /// The next bounded maintenance unit remains internal.
    Continue,
    /// All modal-maintenance obligations have completed.
    Finished,
    /// A reset removed a queue entry and returned its optional payload.
    DiscardEvent(Option<PayloadHandle>),
    /// Release this canceled value outside machine mutation.
    Release(#[doc = "Owned payload removed by reset or deactivation."] PayloadHandle),
    /// Return a retained event to the canonical event queue.
    Reinsert(#[doc = "Owned event updated for suspension, resumption, or modal revision."] Event),
    /// Insert declared startup, reset, or timer work.
    Create {
        #[doc = "Compiled lifecycle reaction or timer destination."]
        target: EventTarget,
        #[doc = "Checked logical tag of the new modal event."]
        tag: Tag,
    },
}

/// The machine-owned continuation of initial activation, reset, or history maintenance.
///
/// Its stage retains the next table or relationship operation.
/// Its pending event bridges removal and reinsertion, so failure and abort must consume this cursor through its cancellation path.
pub(crate) struct ModalWork {
    /// Next bounded modal-maintenance operation.
    stage: Stage,
    /// Declared transition, or no transition during initial activation.
    effect: Option<ModeEffectImage>,
    /// Selected invocation whose projection includes this transition's possible consequences.
    reaction: Option<ReactionIndex>,
    /// Logical tag at which the transition takes effect.
    tag: Tag,
    /// Modal revision stamped on retained and created events.
    revision: u64,
    /// Owned event retained between heap removal and reinsertion.
    pending: Option<Event>,
    /// The selected mode has not completed its first activation.
    first_entry: bool,
}

impl ModalWork {
    /// Report only completed transitions. Initial activation has no transition.
    pub fn committed(&self) -> Option<(boomerang_runtime_types::image::ModeIndex, Tag)> {
        self.effect
            .filter(|_| matches!(self.stage, Stage::Done))
            .map(|effect| (effect.target, self.tag))
    }

    /// A removed event keeps its queue slot until the reinsertion unit.
    pub fn holds_event(&self) -> bool {
        self.pending.is_some()
    }

    /// Consumes canceled modal maintenance and returns its temporarily held payload, if any.
    ///
    /// The machine calls this during cleanup after it stops ordinary modal work.
    /// The returned handle joins the explicit release path instead of disappearing with the cursor.
    pub fn cancel(self) -> Option<PayloadHandle> {
        self.pending.and_then(|event| event.payload)
    }
    /// Creates the bounded initial scope-activation cursor.
    pub fn initial(view: &LocalScheduleView<'_>) -> Self {
        Self {
            stage: Stage::Flags(view.enclave().scopes().keys(), None, true, false),
            effect: None,
            reaction: None,
            tag: Tag::ZERO,
            revision: 0,
            pending: None,
            first_entry: false,
        }
    }
    /// Creates a cursor for the declared mode effect, effective tag, and checked revision.
    ///
    /// Preflight checks the selected invocation's affected-reactor projection before changing modes or publishing modal work.
    /// Each unit checks one projected reactor. Unaffected reactors retain independent finality.
    /// The same projection keeps the active invocation accountable until modal maintenance finishes.
    pub fn transition(
        effect: ModeEffectImage,
        reaction: ReactionIndex,
        tag: Tag,
        revision: u64,
    ) -> Self {
        Self {
            stage: Stage::Validate(0),
            effect: Some(effect),
            reaction: Some(reaction),
            tag,
            revision,
            pending: None,
            first_entry: false,
        }
    }

    /// Converts an eligible lifecycle entry into a request for event insertion.
    fn create(
        &self,
        entry: Entry,
        active: impl FnOnce(ActionIndex) -> bool,
    ) -> Result<ModalStep, ExecutionError> {
        let reset = self.effect.unwrap().transition == TransitionKind::Reset;
        Ok(
            match entry.create(self.tag, reset, self.first_entry, active)? {
                Some((target, tag)) => ModalStep::Create { target, tag },
                None => ModalStep::Continue,
            },
        )
    }

    /// Advances one modal accounting unit over the current checked image and canonical storage.
    ///
    /// The machine calls this before its ordinary work phase while a modal transition remains active.
    /// A returned event or payload transfers back to that owner for the next queue or release operation.
    /// Arithmetic or capacity failure leaves any retained obligation available to the machine's failure cleanup.
    pub fn unit<Q: EventQueue + ?Sized, J: CommandJournal + ?Sized>(
        &mut self,
        view: &LocalScheduleView<'_>,
        parts: &mut StorageParts<'_, Q, J>,
    ) -> Result<ModalStep, ExecutionError> {
        let image = view.enclave();
        let target_scope = self.effect.map(|e| image.modes()[e.target].scope());
        match self.stage {
            Stage::Validate(index) => {
                if let Some(reactor) = view.reaction_dependants(self.reaction.unwrap()).get(index) {
                    if parts.reactors[*reactor]
                        .finality
                        .is_some_and(|bound| bound.covers(self.tag))
                    {
                        return Err(ExecutionError::Invocation);
                    }
                    self.stage = Stage::Validate(index + 1);
                } else {
                    self.stage = Stage::Switch;
                }
            }
            Stage::Switch => {
                let effect = self.effect.unwrap();
                let owner = image.modes()[effect.target].reactor();
                self.first_entry = !parts.modes[effect.target].entered;
                parts.reactors[owner].mode = Some(effect.target);
                parts.modes[effect.target].entered = true;
                self.stage = if effect.transition == TransitionKind::Reset {
                    Stage::Children(image.reactors().keys(), None)
                } else {
                    Stage::Flags(view.enclave().scopes().keys(), None, true, false)
                };
            }
            Stage::Children(mut keys, parent) => {
                if let Some(reactor) = keys.peek() {
                    let node = parent.unwrap_or(image.reactors()[reactor].root_scope());
                    if Some(node) == target_scope {
                        let owner = image.modes()[self.effect.unwrap().target].reactor();
                        if reactor != owner {
                            parts.reactors[reactor].mode = image.reactors()[reactor].initial_mode();
                        }
                        keys.next();
                        self.stage = Stage::Children(keys, None);
                    } else if let Some(next) = image.scopes()[node].parent() {
                        self.stage = Stage::Children(keys, Some(next));
                    } else {
                        keys.next();
                        self.stage = Stage::Children(keys, None);
                    }
                } else {
                    self.stage = Stage::Flags(view.enclave().scopes().keys(), None, true, false);
                }
            }
            Stage::Flags(mut keys, parent, enabled, reset) => {
                let Some(scope) = keys.peek() else {
                    self.stage = if self.effect.is_none() {
                        Stage::Done
                    } else {
                        Stage::Events(0)
                    };
                    return Ok(ModalStep::Continue);
                };
                let node = parent.unwrap_or(scope);
                let row = &image.scopes()[node];
                let enabled = enabled
                    && row
                        .mode()
                        .is_none_or(|m| parts.reactors[image.modes()[m].reactor()].mode == Some(m));
                let reset = reset
                    || (target_scope == Some(node)
                        && self
                            .effect
                            .is_some_and(|e| e.transition == TransitionKind::Reset));
                if let Some(next) = row.parent() {
                    self.stage = Stage::Flags(keys, Some(next), enabled, reset);
                } else {
                    let state = &mut parts.scopes[scope];
                    *state = scope_after(state, enabled, reset, self.tag);
                    if self.effect.is_none() && enabled {
                        if let Some(mode) = image.scopes()[scope].mode() {
                            parts.modes[mode].entered = true;
                        }
                    }
                    keys.next();
                    self.stage = Stage::Flags(keys, None, true, false);
                }
            }
            Stage::Events(index) => {
                let Some(event) = parts.events.at(index) else {
                    self.stage = Stage::Actions(image.actions().keys());
                    return Ok(ModalStep::Continue);
                };
                if event.modal_revision == self.revision {
                    self.stage = Stage::Events(index + 1);
                    return Ok(ModalStep::Continue);
                }
                let state = &parts.scopes[event.target.scope(image)];
                let change = event_change(
                    image,
                    event.target,
                    event.tag,
                    event.suspended,
                    state,
                    self.tag,
                )?;
                match change {
                    EventChange::Keep => self.stage = Stage::Events(index + 1),
                    EventChange::Discard => {
                        let event = parts.events.remove(index).unwrap();
                        self.stage = Stage::Events(0);
                        return Ok(ModalStep::DiscardEvent(event.payload));
                    }
                    EventChange::Retag(tag, suspended) => {
                        let mut event = parts.events.remove(index).unwrap();
                        event.tag = tag;
                        event.suspended = suspended;
                        event.modal_revision = self.revision;
                        self.pending = Some(event);
                        self.stage = Stage::Reinsert;
                    }
                }
            }
            Stage::Reinsert => {
                self.stage = Stage::Events(0);
                return Ok(ModalStep::Reinsert(self.pending.take().unwrap()));
            }
            Stage::Actions(mut keys) => {
                if let Some(action) = keys.next() {
                    let state = &parts.scopes[image.actions()[action].scope()];
                    self.stage = Stage::Actions(keys);
                    if !state.active || state.reset {
                        parts.actions[action].present_at = None;
                        if let Some(payload) = parts.actions[action].value.take() {
                            return Ok(ModalStep::Release(payload));
                        }
                    }
                } else {
                    self.stage = Stage::Ready(image.reactions().keys());
                }
            }
            Stage::Ready(mut keys) => {
                if let Some(reaction) = keys.next() {
                    let scope = &parts.scopes[image.reactions()[reaction].scope()];
                    if !scope.active || scope.reset {
                        parts.reactions[reaction].ready = false;
                    }
                    self.stage = Stage::Ready(keys);
                } else {
                    self.stage = Stage::Timers(0);
                }
            }
            Stage::Timers(index) => {
                let scope = target_scope.unwrap();
                if let Some(entry) = image.scope_timer_startups(scope).get(index) {
                    self.stage = Stage::Timers(index + 1);
                    return self.create(Entry::Timer(*entry), |action| {
                        parts.scopes[image.actions()[action].scope()].active
                    });
                }
                self.stage = Stage::Reset(0);
            }
            Stage::Reset(index) => {
                let scope = target_scope.unwrap();
                if let Some(entry) = image.scope_reset_reactions(scope).get(index) {
                    self.stage = Stage::Reset(index + 1);
                    return self.create(Entry::Reset(*entry), |_| unreachable!());
                }
                self.stage = Stage::Startup(0);
            }
            Stage::Startup(index) => {
                let scope = target_scope.unwrap();
                if let Some(entry) = image.scope_startup_reactions(scope).get(index) {
                    self.stage = Stage::Startup(index + 1);
                    return self.create(Entry::Startup(*entry), |_| unreachable!());
                }
                self.stage = Stage::Done;
            }
            Stage::Done => return Ok(ModalStep::Finished),
        }
        Ok(ModalStep::Continue)
    }
}

/// Computes activation and frozen logical time for one scope.
fn scope_after(old: &ScopeState, active: bool, reset: bool, tag: Tag) -> ScopeState {
    ScopeState {
        was_active: old.active,
        entered: old.entered || active,
        active,
        reset,
        suspended_at: if active {
            None
        } else if old.active {
            Some(tag)
        } else {
            old.suspended_at.or(Some(tag))
        },
    }
}

/// Effect of a scope transition on a queued event.
enum EventChange {
    /// Preserve the delivery tag and suspension state.
    Keep,
    /// Remove a logical event on reset.
    Discard,
    /// Update the delivery tag and optional suspension origin.
    Retag(Tag, Option<Tag>),
}

/// Applies the same reset and history rules during preflight and publication.
fn event_change(
    image: &EnclaveImageView<'_>,
    target: EventTarget,
    tag: Tag,
    suspended: Option<Tag>,
    scope: &ScopeState,
    now: Tag,
) -> Result<EventChange, ExecutionError> {
    let logical = match target {
        EventTarget::Port(route) => image.routes()[route].timing_domain() == TimingDomain::Logical,
        EventTarget::Action(action) => !matches!(
            image.actions()[action].timing(),
            ActionTiming::Standard {
                domain: TimingDomain::Physical,
                ..
            }
        ),
        EventTarget::LocalPort(_) | EventTarget::Reaction { .. } => true,
    };
    Ok(match (logical, scope.reset, scope.active, suspended) {
        (true, true, _, _) => EventChange::Discard,
        (true, false, false, None) => EventChange::Retag(tag, Some(now)),
        (true, false, true, Some(origin)) => {
            EventChange::Retag(history_tag(tag, origin, now)?, None)
        }
        _ => EventChange::Keep,
    })
}

/// Computes a scheduled action's checked tag from its effective scope state.
pub(crate) fn scheduled_tag(
    timing: &ActionTiming,
    scope: &ScopeState,
    origin: Tag,
    delay: core::time::Duration,
) -> Result<Tag, ExecutionError> {
    scheduled_from(timing, action_base(timing, scope, origin), delay)
}

/// Applies the declared minimum delay to a resolved scheduling origin.
pub(crate) fn scheduled_from(
    timing: &ActionTiming,
    origin: Tag,
    delay: core::time::Duration,
) -> Result<Tag, ExecutionError> {
    let minimum = match timing {
        ActionTiming::Standard {
            min_delay_nanos, ..
        } => core::time::Duration::from_nanos(*min_delay_nanos),
        _ => core::time::Duration::ZERO,
    };
    let delay = minimum.checked_add(delay).ok_or(ExecutionError::Timing)?;
    origin
        .checked_delay(delay)
        .map_err(|_| ExecutionError::Timing)
}

/// Uses physical invocation time or the inactive logical scope's frozen origin for action scheduling.
pub(crate) fn action_base(timing: &ActionTiming, scope: &ScopeState, active: Tag) -> Tag {
    if matches!(
        timing,
        ActionTiming::Standard {
            domain: TimingDomain::Physical,
            ..
        }
    ) {
        active
    } else {
        scope.suspended_at.unwrap_or(active)
    }
}

/// Preserves residual duration and microsteps when dormant logical work resumes.
pub(crate) fn history_tag(event: Tag, origin: Tag, now: Tag) -> Result<Tag, ExecutionError> {
    let duration = event
        .offset()
        .checked_sub(origin.offset())
        .ok_or(ExecutionError::Timing)?;
    let microstep = if duration.is_zero() {
        now.microstep()
            .checked_add(
                event
                    .microstep()
                    .checked_sub(origin.microstep())
                    .ok_or(ExecutionError::Timing)?,
            )
            .ok_or(ExecutionError::Timing)?
    } else {
        event.microstep()
    };
    let tag = Tag::new(
        now.offset()
            .checked_add(duration)
            .ok_or(ExecutionError::Timing)?,
        microstep,
    );
    if tag <= now {
        now.checked_delay(core::time::Duration::ZERO)
            .map_err(|_| ExecutionError::Timing)
    } else {
        Ok(tag)
    }
}
