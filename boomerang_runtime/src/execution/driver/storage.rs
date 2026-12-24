//! Bounded callback storage before and after reactor initialization.
use super::{invoke_staged, staged_result, CallbackOutcome, CallbackResult};
use crate::{
    error::ExecutionError,
    execution::{context::Staging, invocation::InvocationBuffer},
    storage::{inline_table, InlineTable, PayloadPool, PayloadSlot, Slot},
    time::ExecutionEpoch,
};

/// Fixed payload slots used by generated callback frames.
pub type CallbackPool<T, const P: usize> = PayloadPool<T, InlineTable<PayloadSlot, Slot<T>, P>>;

/// Payload slots and command backing reserved before any reactor factory executes.
pub struct PreparedCallbackStorage<T, const P: usize, const N: usize> {
    /// Epoch-specific backing for callback payload handles.
    pool: CallbackPool<T, P>,
    /// Reserved command space for one invocation.
    commands: InvocationBuffer<N>,
}

impl<T, const P: usize, const N: usize> PreparedCallbackStorage<T, P, N> {
    /// Prepares empty slots for one execution epoch.
    pub fn prepare(epoch: ExecutionEpoch) -> Result<Self, ExecutionError> {
        Ok(Self {
            pool: PayloadPool::new(epoch, inline_table(P, |_| Default::default())?)?,
            commands: Default::default(),
        })
    }

    /// Adds the typed result journal when the Enclave initializes its bindings.
    pub fn activate<V>(self) -> CallbackStorage<T, V, P, N> {
        CallbackStorage {
            pool: self.pool,
            staging: Default::default(),
            commands: self.commands,
        }
    }
}

/// Storage for one Enclave's callback results. `T` is the stored payload and `V` is the callback output.
pub struct CallbackStorage<T, V, const P: usize, const N: usize> {
    /// Owned values addressed by the machine's handles.
    pub pool: CallbackPool<T, P>,
    /// Callback output retained until the driver accepts or rejects it.
    pub staging: Staging<V, N>,
    /// Journal for commands that have acquired payload handles.
    pub commands: InvocationBuffer<N>,
}

impl<T, V, const P: usize, const N: usize> CallbackStorage<T, V, P, N> {
    /// Borrows the retained result with its application-specific payload conversion.
    pub fn result<'a>(
        &'a mut self,
        own: impl FnMut(V) -> Result<T, (ExecutionError, V)> + 'a,
    ) -> impl CallbackResult + 'a {
        staged_result(&mut self.staging, &mut self.pool, &mut self.commands, own)
    }

    /// Invokes a manual callback in a separate journal and transfers its output to command slots.
    pub fn invoke(
        &mut self,
        own: impl FnMut(V) -> Result<T, (ExecutionError, V)>,
        invoke: impl FnOnce(&CallbackPool<T, P>, &mut Staging<V, N>) -> CallbackOutcome,
    ) -> CallbackOutcome {
        invoke_staged(&mut self.pool, &mut self.commands, own, invoke)
    }
}
