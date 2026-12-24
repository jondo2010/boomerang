//! Acceptance and transfer of callback-owned output.
use super::{Command, CommandEffect, ExecutionError};
use crate::{
    execution::{context::Staging, invocation::InvocationBuffer},
    storage::{PayloadPool, PayloadSlot, Slot, TableStorage},
};

/// Output awaiting the driver's acceptance decision for one callback.
pub trait CallbackResult {
    /// Checks effect metadata before any concrete output moves into payload backing.
    fn preflight(
        &mut self,
        _validate: impl FnOnce(
            &mut dyn ExactSizeIterator<Item = CommandEffect>,
        ) -> Result<(), ExecutionError>,
    ) -> Result<(), ExecutionError> {
        Ok(())
    }

    /// Prepares the retained typed result for command validation.
    ///
    /// Call `reject` before destroying any value that preparation rejects.
    /// The binding keeps any materialized command handles in its command slots.
    fn prepare(&mut self, _reject: impl FnMut(ExecutionError)) -> Result<(), ExecutionError> {
        Ok(())
    }

    /// Streams a checked result into the exclusive worker's provisional journal.
    ///
    /// Return `Ok(false)` without emitting a command to use the compatibility slots.
    /// On error the worker releases all commands that the sink already owns.
    fn prepare_into(
        &mut self,
        _emit: impl FnMut(Command) -> Result<(), Command>,
        _reject: impl FnMut(ExecutionError),
    ) -> Result<bool, ExecutionError> {
        Ok(false)
    }

    /// Drops one canceled typed slot outside admission serialization.
    fn discard_command(&mut self, _remaining: usize) -> Result<(), ExecutionError> {
        Err(ExecutionError::Invocation)
    }

    /// Releases any retained typed result after the worker publishes its rejection.
    fn discard(&mut self) {}
}

// A binding can place command handles directly in its command slots.
impl CallbackResult for () {}

/// Borrows the typed output, its payload backing, and its destination command slots.
/// The conversion function supplies the Enclave's payload variant or outbound lease.
pub fn staged_result<'a, V, T, B, const N: usize>(
    staging: &'a mut Staging<V, N>,
    pool: &'a mut PayloadPool<T, B>,
    commands: &'a mut InvocationBuffer<N>,
    own: impl FnMut(V) -> Result<T, (ExecutionError, V)> + 'a,
) -> impl CallbackResult + 'a
where
    B: TableStorage<PayloadSlot, Slot<T>>,
{
    StagedResult {
        staging,
        pool,
        commands,
        own,
    }
}

/// Borrows callback output until the driver accepts or discards its commands.
struct StagedResult<'a, V, T, B: TableStorage<PayloadSlot, Slot<T>>, F, const N: usize> {
    /// Typed effects in callback order.
    staging: &'a mut Staging<V, N>,
    /// Stores values that commands reference by handle.
    pool: &'a mut PayloadPool<T, B>,
    /// Invocation buffer for commands without a direct destination.
    commands: &'a mut InvocationBuffer<N>,
    /// Converts typed output to a stored value or returns the rejected input.
    own: F,
}

impl<V, T, B, F, const N: usize> CallbackResult for StagedResult<'_, V, T, B, F, N>
where
    B: TableStorage<PayloadSlot, Slot<T>>,
    F: FnMut(V) -> Result<T, (ExecutionError, V)>,
{
    fn preflight(
        &mut self,
        validate: impl FnOnce(
            &mut dyn ExactSizeIterator<Item = CommandEffect>,
        ) -> Result<(), ExecutionError>,
    ) -> Result<(), ExecutionError> {
        validate(&mut self.staging.effects())
    }
    fn prepare(&mut self, reject: impl FnMut(ExecutionError)) -> Result<(), ExecutionError> {
        self.staging.materialize_into(
            self.pool,
            &mut self.own,
            |command| self.commands.push(command),
            reject,
        )
    }
    fn prepare_into(
        &mut self,
        emit: impl FnMut(Command) -> Result<(), Command>,
        reject: impl FnMut(ExecutionError),
    ) -> Result<bool, ExecutionError> {
        self.staging
            .materialize_into(self.pool, &mut self.own, emit, reject)?;
        Ok(true)
    }
    fn discard_command(&mut self, remaining: usize) -> Result<(), ExecutionError> {
        self.staging.discard_command(remaining)
    }
    fn discard(&mut self) {
        drop(self.staging.drain());
    }
}

/// Invokes a manual callback in a separate journal and transfers its output to command slots.
pub fn invoke_staged<V, T, B, const N: usize>(
    pool: &mut PayloadPool<T, B>,
    commands: &mut InvocationBuffer<N>,
    own: impl FnMut(V) -> Result<T, (ExecutionError, V)>,
    invoke: impl FnOnce(&PayloadPool<T, B>, &mut Staging<V, N>) -> super::CallbackOutcome,
) -> super::CallbackOutcome
where
    B: TableStorage<PayloadSlot, Slot<T>>,
{
    let mut staging = Staging::default();
    let mut outcome = invoke(pool, &mut staging);
    if staged_result(&mut staging, pool, commands, own)
        .prepare(|_| {})
        .is_err()
    {
        outcome.failed = true;
    }
    outcome
}
