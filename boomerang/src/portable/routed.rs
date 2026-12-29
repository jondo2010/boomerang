//! Adapt an authored method to a generated callback with typed lease-backed ports.
//!
//! The callback borrows its input values for one invocation.
//! The generated adapter stages publications and action requests through the runtime context.
//! It records the external outcome separately so a rejected command cannot erase an effect report.

use super::*;
use boomerang_runtime::execution::invocation::CallbackOutcome;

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
}

impl<F: Fn(RoutedCommand<'_>) -> ReactionResult> Sink for Commands<F> {
    #[inline(always)]
    fn publish(&self, target: Destination<'_>, value: &mut dyn Publication) -> ReactionResult {
        (self.stage)(RoutedCommand::Publish(target.path, value.option()))
    }

    fn schedule(
        &self,
        target: Destination<'_>,
        delay: u64,
        value: &mut dyn Publication,
    ) -> ReactionResult {
        (self.stage)(RoutedCommand::Schedule(target.path, delay, value.option()))
    }

    fn command(&self, role: Role, _: &str, delay: u64, _: &mut dyn Any) -> ReactionResult {
        if role != Role::Stop {
            return Err("unsupported routed command");
        }
        (self.stage)(RoutedCommand::Stop(delay))
    }
}

/// Run a statically selected callback with a lease-backed frame.
#[inline(always)]
pub fn routed_invoke(
    invoke: impl FnOnce(&Frame<'_>) -> InvocationResult,
    tag: Tag,
    slots: &[Slot<'_>],
    reject: &mut impl FnMut(boomerang_runtime::error::ExecutionError),
    stage: impl Fn(RoutedCommand<'_>) -> ReactionResult,
) -> CallbackOutcome {
    let sink = Commands { stage };
    let frame = Frame::new(
        tinymap::TinyMapRef::from_slice(slots),
        Info {
            tag,
            ..Default::default()
        },
        &sink,
    );
    let result = invoke(&frame);
    let (report, result) = frame.finish(result);
    if let Err(message) = result {
        reject(boomerang_runtime::error::ExecutionError::Callback(message));
    }
    CallbackOutcome {
        failed: result.is_err(),
        effect: report,
    }
}
