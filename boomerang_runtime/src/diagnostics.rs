//! Optional scheduler evidence. Events borrow no application data.
//!
//! A sequence identifies one occurrence within a machine. The sink receives the
//! run, Enclave and epoch separately. Loss must never change a scheduler decision.

use crate::{
    sched::{
        machine::{Terminal, WaitSet},
        work::EventTarget,
    },
    time::{ExecutionEpoch, Tag},
};
use boomerang_runtime_types::image::{ActionIndex, PortIndex, ReactionIndex, RouteIndex};

/// A platform callback must return promptly without blocking, allocating or panicking.
pub type Sink = fn(u64, &str, ExecutionEpoch, Event);

/// Per-run selection. The disabled build stores no function pointer or identity.
#[derive(Clone, Copy, Default)]
pub struct Diagnostics {
    /// The platform assigns an identity once for each run.
    #[cfg(feature = "diagnostics")]
    sink: Option<(u64, Sink)>,
}

impl Diagnostics {
    /// Select a prepared platform sink.
    #[cfg(feature = "diagnostics")]
    pub fn new(run: u64, sink: Sink) -> Self {
        Self {
            sink: Some((run, sink)),
        }
    }

    /// Local identity used to link a scheduler record with a wire route.
    pub fn run_id(self) -> Option<u64> {
        #[cfg(feature = "diagnostics")]
        {
            self.sink.map(|(id, _)| id)
        }
        #[cfg(not(feature = "diagnostics"))]
        {
            None
        }
    }

    /// Bind a platform boundary to one machine.
    pub fn scope(self, enclave: &str, epoch: ExecutionEpoch) -> Scope<'_> {
        #[cfg(feature = "diagnostics")]
        {
            Scope {
                context: Some((self, enclave, epoch)),
            }
        }
        #[cfg(not(feature = "diagnostics"))]
        {
            let _ = (enclave, epoch);
            Scope::default()
        }
    }

    /// Report a decision in the supplied execution context.
    #[inline]
    pub fn emit(self, enclave: &str, epoch: ExecutionEpoch, event: Event) {
        #[cfg(feature = "diagnostics")]
        if let Some((run, sink)) = self.sink {
            sink(run, enclave, epoch, event);
        }
        #[cfg(not(feature = "diagnostics"))]
        let _ = (enclave, epoch, event);
    }
}

/// One decision at the point where the runtime knows its outcome.
#[derive(Clone, Copy, Debug)]
pub enum Event {
    /// Construction or lifecycle transition.
    Lifecycle(#[doc = "Static phase name."] &'static str),
    /// A pending turn. A platform still checks its wake token before sleep.
    Wait(
        #[doc = "All outstanding prerequisites."] WaitSet,
        #[doc = "Whether the platform can enter a wait."]
        crate::execution::failure::WaitRegistration,
    ),
    /// The first retained execution failure.
    Failure(#[doc = "Failure category without application error text."] &'static str),
    /// Local execution has ended.
    Terminal(#[doc = "Retained classification."] Terminal),
    /// The producer has no tag if reservation fails.
    Rejected {
        /// Requested physical input.
        action: ActionIndex,
        /// Rejection category.
        reason: &'static str,
    },
    /// A scheduler queue decision. A discarded input has no queue sequence.
    Admission {
        /// Physical, routed, delayed or logical source.
        origin: &'static str,
        /// Selected destination.
        target: EventTarget,
        /// Assigned logical time.
        tag: Tag,
        /// Sequence on successful admission.
        sequence: Option<u64>,
        /// Decision category.
        outcome: &'static str,
    },
    /// Delivery of queued work.
    Delivery {
        /// Queue identity.
        sequence: u64,
        /// Effective time after mode changes.
        tag: Tag,
        /// Delivery destination.
        target: EventTarget,
    },
    /// Dispatch and actual callback boundaries share the same sequence.
    Invocation {
        /// Dispatch order, independent of worker completion order.
        sequence: u64,
        /// Selected method.
        reaction: ReactionIndex,
        /// Logical time.
        tag: Tag,
        /// Dispatch, entry or return outcome.
        phase: &'static str,
    },
    /// A committed output.
    Publication {
        /// Source invocation.
        sequence: u64,
        /// Output key.
        port: PortIndex,
        /// Current time.
        tag: Tag,
    },
    /// An outbound route ticket.
    Route {
        /// Publication sequence.
        sequence: u64,
        /// Local route.
        route: RouteIndex,
        /// Source port.
        port: PortIndex,
        /// Publication time.
        source: Tag,
        /// Logical destination or a pending physical time.
        destination: Option<Tag>,
    },
}

/// Immutable execution identity for the platform and its workers.
#[derive(Clone, Copy, Default)]
pub struct Scope<'a> {
    /// Bound sink and schedule identity.
    #[cfg(feature = "diagnostics")]
    pub(crate) context: Option<(Diagnostics, &'a str, ExecutionEpoch)>,
    /// Preserve the borrowed schedule lifetime in disabled builds.
    #[cfg(not(feature = "diagnostics"))]
    pub(crate) marker: core::marker::PhantomData<&'a ()>,
}

impl Scope<'_> {
    /// A failed producer never enters the queue and has no assigned tag.
    pub fn reject(self, action: ActionIndex, cause: crate::execution::input::InputError) {
        use crate::execution::input::InputError;
        let reason = match cause {
            InputError::Admission(error) => rejection(error),
            InputError::Clock(_) => "clock",
            InputError::Payload(_) => "payload_storage",
            InputError::Failed(error) => failure(error),
        };
        self.record(Event::Rejected { action, reason });
    }

    /// Report a decision from a platform boundary.
    #[inline]
    pub fn record(self, event: Event) {
        #[cfg(feature = "diagnostics")]
        if let Some((sink, enclave, epoch)) = self.context {
            sink.emit(enclave, epoch, event);
        }
        #[cfg(not(feature = "diagnostics"))]
        let _ = event;
    }
}

/// A worker receives only the identity of its own callback.
#[derive(Clone, Copy, Default)]
pub struct Callback<'a> {
    /// Schedule identity shared by this run.
    pub(crate) scope: Scope<'a>,
    /// Retain the ticket identity independently of lane reuse.
    #[cfg(feature = "diagnostics")]
    pub(crate) invocation: Option<(u64, ReactionIndex, Tag)>,
}

impl Callback<'_> {
    /// Mark a callback boundary on its executing thread.
    #[inline]
    pub fn record(self, phase: &'static str) {
        #[cfg(feature = "diagnostics")]
        if let Some((sequence, reaction, tag)) = self.invocation {
            self.scope.record(Event::Invocation {
                sequence,
                reaction,
                tag,
                phase,
            });
        }
        #[cfg(not(feature = "diagnostics"))]
        let _ = (self.scope, phase);
    }
}

/// Give failures stable categories without exposing user strings.
pub fn failure(error: crate::error::ExecutionError) -> &'static str {
    use crate::error::ExecutionError::*;
    match error {
        Capacity { .. } => "capacity",
        StaleIdentity => "identity",
        GenerationExhausted => "generation",
        Timing => "timing",
        Invocation => "invocation",
        Callback(_) => "callback",
        Effect => "effect",
        Deadline { .. } => "deadline",
        Platform => "platform",
    }
}

/// Map failed reservations to safe diagnostic categories.
pub fn rejection(error: crate::error::AdmissionError) -> &'static str {
    use crate::error::AdmissionError::*;
    match error {
        Capacity => "capacity",
        StaleIdentity => "identity",
        Destination => "destination",
        Timing => "timing",
        Closed => "closed",
        GenerationExhausted => "generation",
    }
}
