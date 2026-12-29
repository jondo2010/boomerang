//! Stack-backed projections for generated callbacks. Only the driver commits commands.
//!
//! A generated [`Target`] maps reaction indices to instance methods.
//! [`Dispatch`] borrows the current values for each argument and gives the callback a bounded command buffer.
//! After the callback returns, the adapter transfers its commands into runtime storage.

use super::*;
use crate::binding::{BoundCommands, FrameStorage};
use boomerang_runtime::execution::context::materialize_commands;
use boomerang_runtime::{
    execution::{
        driver::{Bindings, CallbackAccess},
        invocation::{CallbackOutcome, Command},
    },
    sched::{effects::EffectPolicy, machine::Machine},
    storage::{
        inline_table, scheduler::SchedulerStorage, InlineTable, PayloadHandle, PayloadPool,
        PayloadSlot, Slot as Payload,
    },
    time::ExecutionEpoch,
};
use boomerang_runtime_types::image::ReactionIndex;

/// Connect compiled reaction indices to generated reactor state and methods.
pub trait Target {
    /// Return the method descriptor for a known index. Return `None` for an unknown index.
    fn method(id: ReactionIndex) -> Option<&'static Method>;
    /// Invoke the selected reaction with the arguments and capabilities in `frame`.
    fn invoke(&mut self, id: ReactionIndex, frame: &Frame<'_>) -> InvocationResult;
}

/// Bind target state `T` to fixed callback storage for payload set `V`.
/// The compiler sizes the argument and member arrays with `A`, the command buffer with `C` and the payload pool with `P`.
pub struct Dispatch<T, const A: usize, const C: usize, const P: usize, V: PayloadSet> {
    /// Target reactor instances for callback dispatch.
    states: T,
    /// Original reaction error for inspection after failure.
    callback_error: Option<Error>,
    /// Owns payloads in fixed storage for this execution epoch.
    pool: PayloadPool<V, InlineTable<PayloadSlot, Payload<V>, P>>,
    /// Fixed report space for the current invocation.
    commands: [Option<Command>; C],
}
impl<T, const A: usize, const C: usize, const P: usize, V: PayloadSet> Dispatch<T, A, C, P, V> {
    /// Original reaction error for a failed invocation.
    pub fn callback_error(&self) -> Option<Error> {
        self.callback_error
    }
    /// Recover target state after the scheduler terminates.
    pub fn into_states(self) -> T {
        self.states
    }
    /// Associate the target states and an empty payload pool with one execution epoch.
    /// Return an error if the fixed storage cannot represent the requested capacity.
    pub fn new(epoch: ExecutionEpoch, states: T) -> Result<Self, Error> {
        let slots =
            inline_table(P, |_| Payload::default()).map_err(|_| "invalid payload capacity")?;
        let pool = PayloadPool::new(epoch, slots).map_err(|_| "invalid payload pool")?;
        Ok(Self {
            states,
            callback_error: None,
            pool,
            commands: [const { None }; C],
        })
    }
}
impl<T: Target, const A: usize, const C: usize, const P: usize, V: PayloadSet> Bindings<()>
    for Dispatch<T, A, C, P, V>
{
    fn invoke<S: SchedulerStorage, E: EffectPolicy<Permits = ()>>(
        &mut self,
        id: ReactionIndex,
        access: CallbackAccess<'_, ()>,
        machine: &Machine<'_, S, E>,
    ) -> CallbackOutcome {
        let Some(method) = T::method(id) else {
            return CallbackOutcome::INVALID_CALLBACK;
        };
        let mut slots = [const { Slot::EMPTY }; A];
        let mut members = [const { Member::EMPTY }; A];
        let mut pending = boomerang_runtime::execution::context::FixedCommands::<V, C>::default();
        let (effect, result) = {
            let parameters = tinymap::TinyMapRef::from_slice(method.parameters);
            let sink = BoundCommands {
                parameters,
                writer: pending.writer(machine.image().enclave().reactions()[id].mode_effect()),
            };
            let storage = FrameStorage {
                slots: &mut slots,
                members: &mut members,
            };
            let Some(frame) =
                storage.project(machine.callback_inputs(), &self.pool, access.tag(), &sink)
            else {
                return CallbackOutcome::INVALID_CALLBACK;
            };
            frame.finish(self.states.invoke(id, &frame))
        };
        if let Err(error) = result {
            self.callback_error.get_or_insert(error);
            return CallbackOutcome {
                failed: true,
                effect,
            };
        }
        let mut result = materialize_commands(
            pending.commands(),
            &mut self.pool,
            &mut self.commands,
            |_| {},
        );
        result.effect = effect;
        result
    }
    fn commands(&mut self) -> &mut [Option<Command>] {
        &mut self.commands
    }
    fn release(&mut self, p: PayloadHandle) {
        self.pool.release(p).expect("invalid payload release");
    }
}
