//! Canonical scheduler records stored through [`crate::storage::scheduler::SchedulerStorage`].
//!
//! The machine uses these rows to retain active modes, scope activation, ready reactions, computational finality, and effect summaries.
//! They describe scheduler bookkeeping; application state stays in the payload binding.
//! Action and port rows own current-tag payload handles until replacement, modal cancellation, or tag cleanup returns them for release.
//!
//! [`Event`] owns a future action delivery or compiled lifecycle reaction.
//! Its ordering places executable work before suspended work, then compares logical tags and insertion sequences.
//! A suspended event keeps its payload but cannot make the inactive logical scope executable.
//! The machine selects ready reactions by compiled dependency order and local priority after same-tag event delivery.
//! The row updates here suppress duplicate selection without claiming that a callback already ran.
//!
//! The row types mirror compiled model domains without storing the model's application objects.
//! A reactor row records mode and progress; a reaction row records readiness and selection history.
//! Action and port rows retain value handles for callbacks to resolve through their payload binding.
//! Delayed ports use queued events. Immediate port propagation continues at the current tag.

use crate::{
    storage::PayloadHandle,
    time::{ProgressBound, Tag},
};
use boomerang_runtime_types::image::*;

#[cfg(test)]
mod test;

/// The machine's mutable state for one compiled reactor instance.
///
/// Modal maintenance updates its selected mode.
/// Progress publication advances computational finality, while invocation and ledger reports retain this reactor's direct external outcomes.
#[derive(Default)]
pub struct ReactorState {
    /// Reserved invocation lane until callback and journal accounting retire.
    pub invocation: Option<crate::storage::BatchSlot>,
    /// Currently active canonical mode.
    pub mode: Option<ModeIndex>,
    /// Monotonic computational evidence.
    pub finality: Option<ProgressBound>,
    /// Number of known direct commitments.
    pub commitments: u64,
    /// At least one direct operation failed.
    pub effect_failed: bool,
    /// At least one external outcome remains unknown.
    pub effect_unknown: bool,
}

/// The current action value exposed to reaction bindings at the active tag.
///
/// Delivery moves an event's payload handle here.
/// Replacement, tag cleanup, or modal cancellation returns the prior handle through the machine's explicit release path.
#[derive(Default)]
pub struct ActionState {
    /// Exact delivery tag, including unit-valued lifecycle and timer events.
    pub present_at: Option<Tag>,
    /// The current logical value.
    pub value: Option<PayloadHandle>,
}

/// The current port publication exposed to downstream callbacks at the active tag.
///
/// Accepted port commands replace this handle and activate compiled triggers.
/// The machine releases replaced values and clears remaining values during tag or shutdown cleanup.
#[derive(Default)]
pub struct PortState {
    /// The current logical value.
    pub value: Option<PayloadHandle>,
}

/// Whether modal activation has entered this compiled mode before.
///
/// Maintenance records entry before its startup reactions dispatch.
/// This state controls first-entry startup selection; it does not prove that a startup callback ran.
#[derive(Default)]
pub struct ModeState {
    /// The mode has entered before; first-entry startup selection must not repeat solely because history resumes it.
    pub entered: bool,
}

/// Activation and suspension facts for one compiled modal scope.
///
/// The modal cursor derives these flags through ancestor relationships before it adjusts queued events.
/// Inactive logical scopes use `suspended_at` as their frozen scheduling origin.
#[derive(Default)]
pub struct ScopeState {
    /// The scope permits ordinary work.
    pub active: bool,
    /// Activation before the pending modal transition.
    pub was_active: bool,
    /// This scope was active after at least one complete ancestry check.
    pub entered: bool,
    /// Pending reset includes this scope.
    pub reset: bool,
    /// Local clock freeze origin while this scope is inactive.
    pub suspended_at: Option<Tag>,
}

/// Readiness, selection history, and shutdown eligibility for one compiled reaction.
///
/// Event propagation marks readiness; selection records the current tag before permit preparation and callback dispatch.
/// That history suppresses duplicate selection without claiming that the callback actually ran.
#[derive(Default)]
pub struct ReactionState {
    /// This reaction belongs to the current authorized shutdown.
    pub shutdown: bool,
    /// A ready invocation at the current tag.
    pub ready: bool,
    /// Last selected tag for duplicate suppression, recorded before permit preparation and callback dispatch.
    pub last: Option<Tag>,
}

/// The compiled destination of a queued event.
///
/// Action events deliver ordinary inputs and timers.
/// Reaction events represent startup, reset, or shutdown work whose optional input remains owned by executor bookkeeping.
#[derive(Clone, Copy, Debug)]
pub enum EventTarget {
    /// Delayed delivery within a closed Enclave.
    LocalPort(#[doc = "Compiled input."] PortIndex),
    /// Canonical routed-port delivery.
    Port(#[doc = "Inbound endpoint that owns the destination port."] RouteIndex),
    /// Ordinary action or timer delivery.
    Action(#[doc = "Typed action or timer destination."] ActionIndex),
    /// Compiled reset, startup, or shutdown work.
    Reaction {
        /// Actual lifecycle reaction.
        reaction: ReactionIndex,
        /// Optional executor-owned action input.
        input: Option<ActionIndex>,
    },
}

impl EventTarget {
    /// Returns the destination's compiled scope.
    pub fn scope(self, image: &EnclaveImageView<'_>) -> ScopeIndex {
        match self {
            Self::LocalPort(port) => image.ports()[port].scope(),
            Self::Port(route) => image.ports()[image.routes()[route].local_port()].scope(),
            Self::Action(a) => image.actions()[a].scope(),
            Self::Reaction { reaction, .. } => image.reactions()[reaction].scope(),
        }
    }
}

/// A logical work obligation retained in the canonical event queue.
///
/// It owns any payload until delivery or cancellation transfers that handle elsewhere.
/// Its suspension state affects eligibility without removing ownership, and its sequence preserves deterministic order among equal tags.
#[derive(Debug)]
pub struct Event {
    /// Executable tag.
    pub tag: Tag,
    /// Stable publication order within a tag.
    pub sequence: u64,
    /// Typed destination.
    pub target: EventTarget,
    /// Last modal maintenance revision.
    pub modal_revision: u64,
    /// Owned payload identity.
    pub payload: Option<PayloadHandle>,
    /// Modal suspension origin. Suspended work has no execution eligibility.
    pub suspended: Option<Tag>,
}

impl Event {
    /// Returns suspension, tag, and sequence order for the canonical event heap.
    pub fn order(&self) -> (bool, Tag, u64) {
        (self.suspended.is_some(), self.tag, self.sequence)
    }
}
