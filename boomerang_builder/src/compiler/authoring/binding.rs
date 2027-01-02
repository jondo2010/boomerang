//! Bind ordered reaction arguments to compiled callback slots.
use super::*;
use boomerang_runtime_types::image::{ActionIndex, PortIndex};

/// One method parameter paired with its compiled scheduler destination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArgumentBinding<'a> {
    /// Borrow the current action payload with its presence requirement.
    ActionRead(&'a str, ActionIndex, bool),
    /// A port bank in declaration order. Each entry retains its logical member path.
    Bank {
        /// Path of the entire collection.
        path: &'a str,
        /// True when the reaction can publish to these ports.
        write: bool,
        /// Individual port bindings in lane order.
        members: Vec<(&'a str, PortIndex)>,
    },
    /// Transition target and policy from the reaction declaration.
    Transition(&'a str, ModeTransitionKind),
    /// Path, port and presence requirement.
    Read(&'a str, PortIndex, bool),
    /// Output publication.
    Write(&'a str, PortIndex),
    /// Unit action scheduling.
    Schedule(&'a str, ActionIndex),
    /// Action or timer presence.
    Presence(&'a str, ActionIndex),
    /// Current tag without a scheduler slot.
    Tag,
    /// Shutdown authority without a scheduler slot.
    Stop,
}

impl ReactionDeclaration {
    /// Check the ordered callback layout before either driver creates executable bindings.
    pub fn bind_arguments(
        &self,
        slots: &[CallbackArgument],
    ) -> Result<Vec<ArgumentBinding<'_>>, DeclarationError> {
        use ArgumentBinding as Bound;
        use ReactionArgument as Arg;
        let mut slots = slots.iter().copied();
        let mut result = Vec::with_capacity(self.arguments.len());
        let mut arguments = self.arguments.iter();
        while let Some(arg) = arguments.next() {
            let invalid = || DeclarationError::Layout(self.name.clone(), result.len());
            let binding = match arg {
                Arg::Transition(name, kind) => Bound::Transition(name, *kind),
                Arg::Aggregate(path, width) => {
                    // The descriptor expands a bank into scheduler slots. Both dispatchers
                    // need one argument with its complete member list, including absent inputs.
                    let mut members = Vec::new();
                    let write = matches!(arguments.as_slice().first(), Some(Arg::Write(_)));
                    for _ in 0..*width {
                        members.push(match (write, arguments.next(), slots.next()) {
                            (
                                true,
                                Some(Arg::Write(name)),
                                Some(CallbackArgument::Output(port)),
                            )
                            | (
                                false,
                                Some(Arg::OptionalRead(name)),
                                Some(CallbackArgument::Input(port)),
                            ) => (name.as_str(), port),
                            _ => return Err(invalid()),
                        });
                    }
                    Bound::Bank {
                        path,
                        write,
                        members,
                    }
                }
                Arg::Tag => Bound::Tag,
                Arg::Stop => Bound::Stop,
                _ => match (arg, slots.next()) {
                    (
                        Arg::Read(path) | Arg::OptionalRead(path),
                        Some(CallbackArgument::Input(port)),
                    ) => Bound::Read(path, port, matches!(arg, Arg::Read(_))),
                    (Arg::Write(path), Some(CallbackArgument::Output(port))) => {
                        Bound::Write(path, port)
                    }
                    (
                        Arg::Read(path) | Arg::OptionalRead(path),
                        Some(CallbackArgument::Action(key)),
                    ) => Bound::ActionRead(path, key, matches!(arg, Arg::Read(_))),
                    (Arg::Schedule(path), Some(CallbackArgument::Action(action))) => {
                        Bound::Schedule(path, action)
                    }
                    (Arg::Presence(path), Some(CallbackArgument::Presence(action))) => {
                        Bound::Presence(path, action)
                    }
                    _ => return Err(invalid()),
                },
            };
            result.push(binding);
        }
        if slots.next().is_some() {
            return Err(DeclarationError::Layout(self.name.clone(), result.len()));
        }
        Ok(result)
    }
}
