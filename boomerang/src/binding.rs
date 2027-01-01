//! Shared callback projection and indexed command submission for runtime-compiled and portable execution.

use super::*;
use boomerang_runtime::{
    execution::context::{CommandSlots, Submission},
    sched::machine::CallbackInputs,
    storage::{PayloadPool, PayloadSlot, Slot as Payload, TableStorage},
};
use boomerang_runtime_types::image::{ActionIndex, PortIndex, TransitionKind};
use core::time::Duration;
use tinymap::TinyMapRef;

/// One resolved callback argument and its access to compiled resources.
pub struct Parameter<'a, M> {
    /// Paths and port indices for members of an indexed port collection.
    pub members: M,
    /// Operation that the callback can perform through this parameter.
    pub role: Role,
    /// Resolved resource path for this argument.
    pub path: &'a str,
    /// Port index for a scalar port binding.
    pub port: Option<PortIndex>,
    /// Action index for a timer or action binding.
    pub timer: Option<ActionIndex>,
    /// Whether the callback needs a present value for this argument.
    #[cfg_attr(
        not(feature = "portable"),
        allow(
            dead_code,
            reason = "Only portable targets verify required inputs against a separate schema."
        )
    )]
    pub required: bool,
}

impl Slot<'_> {
    /// Empty slot before projection.
    pub(crate) const EMPTY: Self = Self {
        members: &[],
        role: Role::Invalid,
        path: "",
        value: None,
    };
}
impl Member<'_> {
    /// Empty member before projection.
    pub(crate) const EMPTY: Self = Self {
        path: "",
        value: None,
    };
}

/// Temporary caller-owned storage. The hosted worker and portable stack supply the same slices.
pub(crate) struct FrameStorage<'a> {
    /// One slot per signature parameter.
    pub slots: &'a mut [Slot<'a>],
    /// One contiguous buffer for all banks in signature order.
    pub members: &'a mut [Member<'a>],
}

impl<'a> FrameStorage<'a> {
    /// Project only the current tag. No payload handle leaves scheduler ownership.
    #[inline]
    pub fn project<
        V: PayloadSet,
        B: TableStorage<PayloadSlot, Payload<V>>,
        M: AsRef<[(&'a str, PortIndex)]>,
        S: CommandSlots<Value = V>,
    >(
        self,
        inputs: CallbackInputs<'_>,
        pool: &'a PayloadPool<V, B>,
        tag: Tag,
        sink: &'a BoundCommands<'a, M, S>,
    ) -> Option<Frame<'a>> {
        let parameters = sink.parameters;
        let slots = self.slots.get_mut(..parameters.len())?;
        let mut remaining = self.members;
        let read = |port| {
            inputs
                .port_value(port)
                .map(|handle| pool.get(handle).map(PayloadSet::borrow))
                .transpose()
                .ok()
        };
        for (slot, p) in slots.iter_mut().zip(parameters.values()) {
            let bank = p.members.as_ref();
            let (members, rest) = remaining.split_at_mut_checked(bank.len())?;
            remaining = rest;
            for (member, &(path, port)) in members.iter_mut().zip(bank) {
                member.path = path;
                member.value = if p.role == Role::Read {
                    read(port)?
                } else {
                    None
                };
            }
            let value: Option<&dyn Any> = match (p.role, p.timer) {
                (Role::Read, Some(action)) if inputs.action_present(action, tag) => {
                    Some(pool.get(inputs.action_value(action)?).ok()?.borrow())
                }
                (Role::Presence, Some(timer)) => Some(if inputs.action_present(timer, tag) {
                    &true
                } else {
                    &false
                }),
                (Role::Read, None) if bank.is_empty() => read(p.port?)?,
                _ => None,
            };
            *slot = Slot {
                members,
                path: p.path,
                role: p.role,
                value,
            };
        }
        Some(Frame::new(
            TinyMapRef::from_slice(slots),
            Info {
                tag,
                ..Default::default()
            },
            sink,
        ))
    }
}

/// Submit commands through the same verified argument layout used for input projection.
pub(crate) struct BoundCommands<'a, M, S> {
    /// Only declared write and schedule arguments can produce commands.
    pub parameters: TinyMapRef<'a, ArgumentIndex, Parameter<'a, M>>,
    /// Reserves command slots before taking payload ownership.
    pub writer: Submission<S>,
}

impl<'a, M: AsRef<[(&'a str, PortIndex)]>, S: CommandSlots> Sink for BoundCommands<'a, M, S>
where
    S::Value: PayloadSet,
{
    fn publish(&self, target: Destination<'_>, value: &mut dyn Publication) -> ReactionResult {
        let p = self
            .parameters
            .get(target.argument)
            .filter(|p| p.role == Role::Write)
            .ok_or("unknown output")?;
        let port = match target.member {
            Some(index) => p.members.as_ref().get(index).map(|m| m.1),
            None => p.port,
        }
        .ok_or("unknown output")?;
        self.writer.publish(port, || S::Value::take(value))
    }
    fn schedule(
        &self,
        target: Destination<'_>,
        delay: u64,
        value: &mut dyn Publication,
    ) -> ReactionResult {
        let action = self
            .parameters
            .get(target.argument)
            .filter(|p| p.role == Role::Schedule)
            .and_then(|p| p.timer)
            .ok_or("unknown action")?;
        self.writer
            .schedule(action, Duration::from_nanos(delay), || {
                S::Value::take(value)
            })
    }
    #[cfg(feature = "replay")]
    fn wake_at(&self, target: Destination<'_>, tag: Tag) -> ReactionResult {
        let action = self
            .parameters
            .get(target.argument)
            .filter(|p| p.role == Role::Schedule)
            .and_then(|p| p.timer)
            .ok_or("unknown action")?;
        self.writer.wake_at(action, tag)
    }
    fn command(&self, role: Role, _: &str, delay: u64, _: &mut dyn Any) -> ReactionResult {
        match role {
            Role::Reset => self.writer.transition(TransitionKind::Reset),
            Role::History => self.writer.transition(TransitionKind::History),
            Role::Stop => self.writer.stop(Duration::from_nanos(delay)),
            _ => Err("unsupported command"),
        }
    }
}
