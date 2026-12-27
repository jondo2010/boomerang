//! Resolve authored paths and convert typed publications at the runtime boundary.
//!
//! The adapter resolves each path against the current reaction's allowed destinations.
//! The runtime reserves a command slot before it takes the payload.
//! A rejected scheduling request leaves the value available to the caller.

use super::*;
use boomerang_runtime::execution::context::{CommandSlots, Submission};
use boomerang_runtime_types::image::{ActionIndex, PortIndex, TransitionKind};
use core::time::Duration;

/// Resolves writable resource paths for the current reaction.
pub(crate) trait Destinations {
    /// Finds the port index for a publication.
    fn output(&self, path: &str) -> Option<PortIndex>;
    /// Finds the action index for a scheduling request.
    fn action(&self, path: &str) -> Option<ActionIndex>;
}

/// Translates authored commands into runtime submissions.
pub(crate) struct BoundCommands<'a, S> {
    /// Restricts destinations to the current reaction bindings.
    pub routes: &'a dyn Destinations,
    /// Reserves command slots.
    pub writer: Submission<S>,
}

impl<S: CommandSlots> Sink for BoundCommands<'_, S>
where
    S::Value: PayloadSet,
{
    fn publish(&self, path: &str, value: &mut dyn Publication) -> ReactionResult {
        let port = self.routes.output(path).ok_or("unknown output")?;
        self.writer.publish(port, || S::Value::take(value))
    }
    fn schedule(&self, path: &str, delay: u64, value: &mut dyn Publication) -> ReactionResult {
        let action = self.routes.action(path).ok_or("unknown action")?;
        self.writer
            .schedule(action, Duration::from_nanos(delay), || {
                S::Value::take(value)
            })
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
