//! Project resolved callbacks into reactor declarations.

use super::*;
use crate::compiler::{
    PayloadSchema, ReactionArgument, ReactionDeclaration, ReactionTrigger, ReactorDeclaration,
    ReactorField,
};
use core::any::TypeId;

/// Convert a resolved [`Plan`] into a [`ReactorDeclaration`] for the compiler.
///
/// `contract` identifies the public interface. `implementation` names the selected
/// implementation and its descriptor root. The `schema` function maps each local
/// port or action payload type to a stable key shared by host and target.
///
/// Bank arguments expand into individual ports in member order. A deadline handler
/// follows its primary reaction and has no independent triggers.
/// Call [`ReactorDeclaration::resolve_with_bounds`] to validate the declaration
/// against explicit storage budgets.
///
/// # Errors
///
/// Returns a diagnostic for missing schema keys, negative priorities, unsupported
/// resource scopes, or invalid bank projections. Clock, bank index, and deadline
/// information can pass host binding checks but have no portable argument representation.
pub fn project<R: ParameterRole>(
    plan: &Plan<R::Kind, R>,
    contract: &str,
    implementation: &str,
    schema: fn(TypeId) -> Option<&'static str>,
) -> Result<ReactorDeclaration, String> {
    let mut fields = Vec::new();
    for child in &plan.children {
        fields.push(match child.mode {
            Some(mode) => ReactorField::ScopedChild(child.path.clone(), mode.into()),
            None => ReactorField::Child(child.path.clone()),
        });
    }
    for f in &plan.fields {
        let name = f.path.clone();
        if (f.projection.is_some() && !matches!(f.kind.shape(), Shape::Input | Shape::Output))
            || (f.mode.is_some()
                && f.child.is_none()
                && !matches!(
                    f.kind.shape(),
                    Shape::Logical(_) | Shape::Physical(_) | Shape::Timer { .. }
                ))
        {
            return Err(format!("unsupported projection {name}"));
        }
        fields.push(match f.kind.shape() {
            kind @ (Shape::Input | Shape::Output) if f.public || f.child.is_some() => {
                let key =
                    schema(f.payload).ok_or_else(|| format!("unregistered payload for {name}"))?;
                let payload = PayloadSchema {
                    key,
                    local: f.payload,
                };
                match (matches!(kind, Shape::Input), f.child.is_some()) {
                    (true, true) => ReactorField::ChildInput(name, payload),
                    (false, true) => ReactorField::ChildOutput(name, payload),
                    (true, false) => ReactorField::Input(name, payload),
                    (false, false) => ReactorField::Output(name, payload),
                }
            }
            Shape::Timer { offset, period } if !f.public => match (f.mode, period) {
                (Some(scope), _) => ReactorField::ScopedTimer(name, offset, period, scope.into()),
                (None, Some(ns)) => ReactorField::Periodic(name, offset, ns),
                (None, None) => ReactorField::Timer(name, offset),
            },
            Shape::Deadline(ns) if !f.public => ReactorField::Deadline(name, ns),
            Shape::Modes(initial) if !f.public => ReactorField::Modes(name, initial.into()),
            kind @ (Shape::Logical(ns) | Shape::Physical(ns)) if !f.public => {
                let key = schema(f.payload)
                    .ok_or_else(|| format!("unregistered action payload for {name}"))?;
                let action = if matches!(kind, Shape::Physical(_)) {
                    ReactorField::Physical
                } else {
                    ReactorField::Logical
                };
                action(
                    name,
                    ns,
                    f.mode.map(str::to_owned),
                    PayloadSchema {
                        key,
                        local: f.payload,
                    },
                )
            }
            _ => return Err(format!("unsupported reactor resource {name}")),
        });
    }
    let mut reactions = Vec::new();
    for (m, handler) in plan
        .methods
        .iter()
        .flat_map(|body| core::iter::once((body, false)).chain(body.handler().map(|h| (h, true))))
    {
        let deadline = m
            .deadline
            .map(|(ns, response)| (ns, response.map_handler(|id| (*id).to_owned())));
        let mut triggers = Vec::new();
        for t in &m.triggers {
            let before = triggers.len();
            for field in &plan.fields {
                if field
                    .projection
                    .as_ref()
                    .is_some_and(|(base, _, _)| base == t)
                {
                    triggers.push(ReactionTrigger::Field(field.path.clone()));
                }
            }
            if triggers.len() == before {
                triggers.push(match t.as_str() {
                    "reset" => ReactionTrigger::Reset,
                    "startup" => ReactionTrigger::Startup,
                    "shutdown" => ReactionTrigger::Shutdown,
                    _ => ReactionTrigger::Field(t.clone()),
                });
            }
        }
        let mut arguments = Vec::new();
        for (((path, role), required), members) in m.args.iter().zip(&m.required).zip(m.members()) {
            if !members.is_empty() {
                arguments.push(ReactionArgument::Aggregate(
                    path.clone(),
                    members.len().try_into().map_err(|_| "aggregate too wide")?,
                ));
                for member in members {
                    arguments.push(match role.access() {
                        Access::Read => ReactionArgument::OptionalRead(member.clone()),
                        Access::Write => ReactionArgument::Write(member.clone()),
                        _ => return Err(format!("unsupported aggregate {path}")),
                    });
                }
                continue;
            }
            arguments.push(match role.access() {
                Access::Schedule => ReactionArgument::Schedule(path.clone()),
                Access::Presence => ReactionArgument::Presence(path.clone()),
                Access::Read if !required => ReactionArgument::OptionalRead(path.clone()),
                Access::Read => ReactionArgument::Read(path.clone()),
                Access::Write => ReactionArgument::Write(path.clone()),
                Access::Transition(kind) => ReactionArgument::Transition(path.clone(), kind),
                Access::Stop => ReactionArgument::Stop,
                Access::Tag => ReactionArgument::Tag,
                _ => {
                    return Err(format!(
                        "unsupported reaction capability {:?}",
                        role.access()
                    ))
                }
            });
        }
        reactions.push(ReactionDeclaration {
            name: m.id.into(),
            deadline,
            external_effect: m.effect,
            mode: (!m.mode.is_empty()).then(|| m.mode.to_owned()),
            mutable: m.mutable,
            priority: m.priority.try_into().map_err(|_| "negative priority")?,
            triggers: if handler { Vec::new() } else { triggers },
            arguments,
        });
    }
    Ok(ReactorDeclaration {
        contract: contract.into(),
        implementation: implementation.into(),
        fields,
        reactions,
    })
}
