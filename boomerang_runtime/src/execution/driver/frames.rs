//! Typed callback borrows for an execution adapter that owns the issued tickets.

use super::{Bindings, CallbackResult};
use crate::{
    error::ExecutionError,
    execution::invocation::{ActualInvocation, CallbackOutcome, Invocation},
    sched::{effects::EffectPolicy, machine::Machine},
    storage::scheduler::SchedulerStorage,
};

/// A generated callback with exclusive state and immutable inputs.
pub trait CallbackFrame {
    /// Private output storage for this callback.
    type Journal;

    /// Runs the callback and reports rejection before destroying any rejected output.
    fn run(
        self,
        journal: &mut Self::Journal,
        reject: &mut impl FnMut(ExecutionError),
    ) -> CallbackOutcome;
}

/// A set of disjoint borrows from one generated binding.
pub trait FrameSession<'a> {
    /// One callback prepared from the session.
    type Frame;

    /// Checks the selected callback and resolves its arguments through the live ticket.
    fn prepare<S: SchedulerStorage, E: EffectPolicy<Permits = ()>>(
        &mut self,
        machine: &'a Machine<'_, S, E>,
        ticket: &Invocation<()>,
        selected: ActualInvocation,
    ) -> Result<Self::Frame, ExecutionError>;
}

/// Generated frames and their independent callback journals.
///
/// The execution adapter supplies any cross-thread bounds. The portable binding
/// keeps the same state and payload types when callbacks execute sequentially.
pub trait FrameBindings: Bindings<()> {
    /// Concrete staged output for one callback.
    type Journal: Default;
    /// Frame that borrows only the fields needed by its callback.
    type Frame<'a>: CallbackFrame<Journal = Self::Journal>
    where
        Self: 'a;
    /// Owner of the disjoint frame borrows.
    type Session<'a>: FrameSession<'a, Frame = Self::Frame<'a>>
    where
        Self: 'a;

    /// Borrows reactor state and typed inputs for the current batch.
    fn frame_session(&mut self) -> Self::Session<'_>;

    /// Adapts a completed frame journal, or the binding's own journal for sequential execution.
    /// Both paths use the same payload pool and command slots.
    fn frame_result<'a>(
        &'a mut self,
        journal: Option<&'a mut Self::Journal>,
    ) -> impl CallbackResult + 'a;
}
