//! Stack-backed projections for generated callbacks. Only the driver commits commands.
//!
//! A generated [`Target`] maps reaction indices to instance methods.
//! [`Dispatch`] borrows the current values for each argument and gives the callback a bounded command buffer.
//! After the callback returns, the adapter transfers its commands into runtime storage.

use super::*;
use crate::binding::{BoundCommands, Destinations};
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
use core::cell::Cell;

/// Connect compiled reaction indices to generated reactor state and methods.
pub trait Target {
    /// Return the method descriptor for a known index. Return `None` for an unknown index.
    fn method(id: ReactionIndex) -> Option<&'static Method>;
    /// Invoke the selected reaction with the arguments and capabilities in `frame`.
    fn invoke(&mut self, id: ReactionIndex, frame: &Frame<'_>) -> ReactionResult;
}

impl Destinations for Method {
    fn output(&self, path: &str) -> Option<PortIndex> {
        self.parameters
            .iter()
            .filter(|p| p.role == Role::Write)
            .find_map(|p| {
                if p.path == path {
                    p.port
                } else {
                    p.members
                        .iter()
                        .find(|(name, _)| *name == path)
                        .map(|(_, port)| *port)
                }
            })
    }
    fn action(&self, path: &str) -> Option<ActionIndex> {
        self.parameters
            .iter()
            .find(|p| p.path == path && p.role == Role::Schedule)
            .and_then(|p| p.timer)
    }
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
        let mut slots = [const {
            Slot {
                members: &[],
                role: Role::Invalid,
                path: "",
                value: None,
            }
        }; A];
        let Some(slots) = slots.get_mut(..method.parameters.len()) else {
            return CallbackOutcome::INVALID_CALLBACK;
        };
        let mut lanes = [const {
            Member {
                path: "",
                value: None,
            }
        }; A];
        let mut remaining = &mut lanes[..];
        for (slot, p) in slots.iter_mut().zip(method.parameters) {
            slot.path = p.path;
            slot.role = p.role;
            if let Some(timer) = p.timer {
                if p.role == Role::Read {
                    if machine.action_present(timer, access.tag()) {
                        let Some(value) = machine
                            .action_value(timer)
                            .and_then(|h| self.pool.get(h).ok())
                        else {
                            return CallbackOutcome::INVALID_CALLBACK;
                        };
                        slot.value = Some(value.borrow());
                    }
                    continue;
                }
                slot.value = Some(if machine.action_present(timer, access.tag()) {
                    &true
                } else {
                    &false
                });
            }
            if !p.members.is_empty() {
                let Some((members, rest)) = remaining.split_at_mut_checked(p.members.len()) else {
                    return CallbackOutcome::INVALID_CALLBACK;
                };
                remaining = rest;
                for (member, &(path, port)) in members.iter_mut().zip(p.members) {
                    member.path = path;
                    if p.role == Role::Read {
                        if let Some(handle) = machine.port_value(port) {
                            let Ok(value) = self.pool.get(handle) else {
                                return CallbackOutcome::INVALID_CALLBACK;
                            };
                            member.value = Some(value.borrow());
                        }
                    }
                }
                slot.members = members;
            } else if p.role == Role::Read {
                let Some(port) = p.port else {
                    return CallbackOutcome::INVALID_CALLBACK;
                };
                if let Some(handle) = machine.port_value(port) {
                    let Ok(value) = self.pool.get(handle) else {
                        return CallbackOutcome::INVALID_CALLBACK;
                    };
                    slot.value = Some(value.borrow());
                }
            }
        }
        let mut pending = boomerang_runtime::execution::context::FixedCommands::<V, C>::default();
        let mut effect = boomerang_runtime::sched::effects::DirectOutcome::None;
        let result = {
            let sink = BoundCommands {
                routes: method,
                writer: pending.writer(
                    machine.image().enclave().reactions()[id].mode_effect(),
                    &mut effect,
                ),
            };
            let frame = Frame {
                slots,
                info: Info {
                    tag: access.tag(),
                    ..Default::default()
                },
                failure: Cell::new(None),
                sink: &sink,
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
