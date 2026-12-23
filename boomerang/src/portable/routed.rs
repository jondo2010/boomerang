//! Adapt an authored method to a generated callback with typed lease-backed ports.
//!
//! The callback borrows its input values for one invocation.
//! The generated adapter stages publications and action requests through the runtime context.
//! It records the external outcome separately so a rejected command cannot erase an effect report.

use super::*;
use boomerang_runtime::execution::invocation::CallbackOutcome;
use boomerang_runtime::sched::effects::DirectOutcome as Outcome;
use core::cell::Cell;

/// A command staged by an authored deployment callback.
pub enum RoutedCommand<'a> {
    /// Output path and the typed option that owns its value.
    Publish(&'a str, &'a mut dyn Any),
    /// Action path, delay in nanoseconds and typed option for ownership recovery.
    Schedule(&'a str, u64, &'a mut dyn Any),
    /// Graceful shutdown delay in nanoseconds.
    Stop(u64),
}

/// The generated closure stages commands in the scheduler's callback context.
struct Commands<F> {
    /// Transfers each command to the generated callback context.
    stage: F,
    /// Latest direct effect that the callback reported.
    outcome: Cell<Outcome>,
}

impl<F: Fn(RoutedCommand<'_>) -> ReactionResult> Sink for Commands<F> {
    #[inline(always)]
    fn publish(&self, path: &str, value: &mut dyn Publication) -> ReactionResult {
        (self.stage)(RoutedCommand::Publish(path, value.option()))
    }

    fn schedule(&self, path: &str, delay: u64, value: &mut dyn Publication) -> ReactionResult {
        (self.stage)(RoutedCommand::Schedule(path, delay, value.option()))
    }

    fn command(&self, role: Role, _: &str, delay: u64, _: &mut dyn Any) -> ReactionResult {
        if role != Role::Stop {
            return Err("unsupported routed command");
        }
        (self.stage)(RoutedCommand::Stop(delay))
    }

    fn effect(&self, effect: DirectOutcome) -> ReactionResult {
        self.outcome.set(effect.into());
        Ok(())
    }
}

/// Run a statically selected callback with a lease-backed frame.
#[inline(always)]
pub fn routed_invoke<Key>(
    state: &mut impl InvokeReaction<Key>,
    tag: Tag,
    slots: &[Slot<'_>],
    reject: &mut impl FnMut(boomerang_runtime::error::ExecutionError),
    stage: impl Fn(RoutedCommand<'_>) -> ReactionResult,
) -> CallbackOutcome {
    let sink = Commands::new(stage);
    let frame = sink.frame(tag, slots);
    let result = state.invoke_reaction(&frame);
    let result = frame.finish(result);
    if let Err(message) = result {
        reject(boomerang_runtime::error::ExecutionError::Callback(message));
    }
    CallbackOutcome {
        failed: result.is_err(),
        effect: sink.outcome.get(),
    }
}

impl<F: Fn(RoutedCommand<'_>) -> ReactionResult> Commands<F> {
    /// Starts a submission with no direct effect.
    fn new(stage: F) -> Self {
        Self {
            stage,
            outcome: Cell::new(Outcome::None),
        }
    }

    /// Binds the current tag and borrowed arguments to this command sink.
    #[inline(always)]
    fn frame<'a>(&'a self, tag: Tag, slots: &'a [Slot<'a>]) -> Frame<'a> {
        Frame {
            slots,
            info: Info {
                tag,
                ..Default::default()
            },
            failure: Cell::new(None),
            sink: self,
        }
    }
}
