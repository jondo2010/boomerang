//! Convert owned command values into handles after the callback releases its inputs.
use crate::{
    error::ExecutionError,
    execution::invocation::Command,
    storage::{PayloadHandle, PayloadPool, PayloadSlot, Slot, TableStorage},
};
use boomerang_runtime_types::image::{ActionIndex, ModeEffectImage, PortIndex};
use core::time::Duration;

/// An owned typed value awaiting conversion into a checked payload handle.
pub enum StagedCommand<V> {
    /// A lifecycle request in authored command order.
    Stop(#[doc = "Authorized stop request."] crate::sched::lifecycle::StopRequest),
    #[cfg(feature = "replay")]
    /// Wake a logical action at an exact future tag without a payload.
    WakeAt {
        /// Declared action destination.
        action: ActionIndex,
        /// Delivery tag including the microstep.
        tag: crate::time::Tag,
    },
    /// A delayed action value.
    Schedule {
        /// Destination fixed by generated declarations.
        action: ActionIndex,
        /// Additional action delay.
        delay: Duration,
        /// Concrete owned payload.
        value: V,
    },
    /// A same-tag port publication.
    Port {
        /// Destination fixed by generated declarations.
        port: PortIndex,
        /// Concrete owned payload.
        value: V,
    },
    /// An exact declared modal transition.
    Mode(#[doc = "Declared transition."] ModeEffectImage),
}

impl<V> StagedCommand<V> {
    /// Convert each owned value into a pool handle at its destination.
    // Keep the payload conversion inside the command loop so each value moves directly to its destination.
    #[inline(always)]
    pub(super) fn materialize(
        self,
        store: impl FnOnce(Option<PortIndex>, V) -> Result<PayloadHandle, ExecutionError>,
    ) -> Result<Command, ExecutionError> {
        Ok(match self {
            #[cfg(feature = "replay")]
            Self::WakeAt { action, tag } => Command::WakeAt { action, tag },
            Self::Mode(effect) => Command::Mode(effect),
            Self::Stop(request) => Command::Stop(request),
            Self::Port { port, value } => Command::SetPort {
                port,
                payload: store(Some(port), value)?,
            },
            Self::Schedule {
                action,
                delay,
                value,
            } => Command::Schedule {
                action,
                delay,
                payload: Some(store(None, value)?),
            },
        })
    }
}

/// Transfer a complete append-only result. The caller owns emitted handles on failure.
/// Reserve the entire payload batch before moving the first value.
pub fn materialize_commands<V, B: TableStorage<PayloadSlot, Slot<V>>>(
    rows: &mut [Option<StagedCommand<V>>],
    pool: &mut PayloadPool<V, B>,
    commands: &mut [Option<Command>],
    mut publish: impl FnMut(PortIndex),
) -> crate::execution::invocation::CallbackOutcome {
    use crate::execution::invocation::CallbackOutcome;
    let mut count = 0;
    for row in rows.iter() {
        match row {
            None => return CallbackOutcome::INVALID_CALLBACK,
            Some(StagedCommand::Port { .. } | StagedCommand::Schedule { .. }) => count += 1,
            _ => {}
        }
    }
    if rows.len() > commands.len() || !pool.reserve_payloads(count) {
        return CallbackOutcome::INVALID_CALLBACK;
    }
    for (row, slot) in rows.iter_mut().zip(commands) {
        let staged = row.take().expect("validated command");
        let Ok(command) =
            staged.materialize(|_, value| pool.insert(value).map_err(|(error, _)| error))
        else {
            return CallbackOutcome::INVALID_CALLBACK;
        };
        *slot = Some(command);
        if let Some(Command::SetPort { port, .. }) = slot {
            publish(*port);
        }
    }
    CallbackOutcome::unit()
}
