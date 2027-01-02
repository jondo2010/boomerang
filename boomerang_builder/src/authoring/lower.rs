//! Project resolved callbacks into reactor declarations.

use super::*;
use crate::compiler::{
    PayloadSchema, ReactionArgument, ReactionDeclaration, ReactionTrigger, ReactorField,
};
use core::any::TypeId;
use tinymap::TinyMap;

/// A projected declaration and the handles for its direct children.
pub struct ProjectedReactor {
    /// Complete the declaration with the selected version and storage bounds.
    pub reactor: ReactorBuilder,
    /// These keys match the children of the source plan.
    pub children: TinyMap<ChildKey, ChildHandle>,
}

/// Convert a resolved [`Plan`] into a [`ProjectedReactor`] with a builder and direct child handles.
///
/// `contract` identifies the public interface. `implementation` names the selected
/// implementation and its descriptor root. The `schema` function maps each local
/// port or action payload type to a stable key shared by host and target.
///
/// Bank arguments expand into individual ports in member order. A deadline handler
/// follows its primary reaction and has no independent triggers.
/// Call [`ReactorBuilder::resolve_with_bounds`] to validate the declaration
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
) -> Result<ProjectedReactor, String> {
    let mut reactor = ReactorBuilder::new(contract, implementation).map_err(|e| e.to_string())?;
    let mut fields = TinyMap::<ResourceKey, FieldHandle>::with_capacity(plan.fields.len());
    let mut children = TinyMap::with_capacity(plan.children.len());
    for child in plan.children.values() {
        let registration = reactor
            .register(
                &child.path,
                BankResource::Child(child.mode),
                child.projection.as_ref(),
            )
            .map_err(|e| e.to_string())?;
        children.insert(registration.child());
    }
    for f in plan.fields.values() {
        let name = &f.path;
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
        let field = match f.kind.shape() {
            kind @ (Shape::Input | Shape::Output) if f.public || f.child.is_some() => {
                let key =
                    schema(f.payload).ok_or_else(|| format!("unregistered payload for {name}"))?;
                let payload = PayloadSchema {
                    key,
                    local: f.payload,
                };
                let resource = match (matches!(kind, Shape::Input), f.child.is_some()) {
                    (true, true) => BankResource::ChildInput(payload),
                    (false, true) => BankResource::ChildOutput(payload),
                    (true, false) => BankResource::Input(payload),
                    (false, false) => BankResource::Output(payload),
                };
                let registration = reactor
                    .register(name, resource, f.projection.as_ref())
                    .map_err(|e| e.to_string())?;
                fields.insert(registration.field);
                continue;
            }
            Shape::Timer { offset, period } if !f.public => match (f.mode, period) {
                (Some(scope), _) => {
                    ReactorField::ScopedTimer(name.clone(), offset, period, scope.into())
                }
                (None, Some(ns)) => ReactorField::Periodic(name.clone(), offset, ns),
                (None, None) => ReactorField::Timer(name.clone(), offset),
            },
            Shape::Deadline(ns) if !f.public => ReactorField::Deadline(name.clone(), ns),
            Shape::Modes(initial) if !f.public => ReactorField::Modes(name.clone(), initial.into()),
            kind @ (Shape::Logical(ns) | Shape::Physical(ns)) if !f.public => {
                let key = schema(f.payload)
                    .ok_or_else(|| format!("unregistered action payload for {name}"))?;
                let action = if matches!(kind, Shape::Physical(_)) {
                    ReactorField::Physical
                } else {
                    ReactorField::Logical
                };
                action(
                    name.clone(),
                    ns,
                    f.mode.map(str::to_owned),
                    PayloadSchema {
                        key,
                        local: f.payload,
                    },
                )
            }
            _ => return Err(format!("unsupported reactor resource {name}")),
        };
        let handle = reactor.field(field).map_err(|e| e.to_string())?;
        fields.insert(handle);
    }
    let member = |key: &ResourceKey| fields[*key];
    for (m, handler) in plan.methods.iter().flat_map(|body| {
        core::iter::once((body, false)).chain(body.handler.as_deref().map(|h| (h, true)))
    }) {
        let deadline = m
            .deadline
            .map(|(ns, response)| (ns, response.map_handler(|id| (*id).to_owned())));
        let mut triggers = Vec::new();
        for trigger in m.activation.iter().filter(|_| !handler) {
            use ReactionTrigger as T;
            match trigger {
                T::Field(Target::Bank(key)) => plan.banks[*key].triggers(&mut triggers, member),
                T::Field(Target::Field(key)) => triggers.push(T::Field(fields[*key])),
                T::Reset => triggers.push(T::Reset),
                T::Startup => triggers.push(T::Startup),
                T::Shutdown => triggers.push(T::Shutdown),
            }
        }
        let mut arguments = Vec::new();
        for ((path, role), binding) in m.args.iter().zip(&m.bindings) {
            if let Some(Target::Bank(key)) = binding.target {
                let access = match role.access() {
                    Access::Read => ReactionArgument::OptionalRead,
                    Access::Write => ReactionArgument::Write,
                    _ => return Err(format!("unsupported aggregate {path}")),
                };
                plan.banks[key].argument(&mut arguments, member, access);
                continue;
            }
            let field = || match binding.target {
                Some(Target::Field(key)) => Ok(fields[key]),
                _ => Err(format!("missing resource for {path}")),
            };
            arguments.push(match role.access() {
                Access::Schedule => ReactionArgument::Schedule(field()?),
                Access::Presence => ReactionArgument::Presence(field()?),
                Access::Read if !binding.required => ReactionArgument::OptionalRead(field()?),
                Access::Read => ReactionArgument::Read(field()?),
                Access::Write => ReactionArgument::Write(field()?),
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
        reactor
            .add_reaction(ReactionDeclaration {
                name: m.id.into(),
                deadline,
                external_effect: m.effect,
                mode: (!m.mode.is_empty()).then(|| m.mode.to_owned()),
                mutable: m.mutable,
                priority: m.priority.try_into().map_err(|_| "negative priority")?,
                triggers,
                arguments,
            })
            .map_err(|e| e.to_string())?;
    }
    Ok(ProjectedReactor { reactor, children })
}
