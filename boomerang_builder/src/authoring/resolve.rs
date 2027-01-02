//! Match reaction parameters to declared resources.

use super::*;
use crate::compiler::ReactionTrigger;
use boomerang_runtime_types::binding::MethodIndex;
use core::any::TypeId;
use std::collections::{BTreeMap, BTreeSet};
use tinymap::TinyMapView;

/// Resolve names once during collection. Only typed targets survive into lowering.
pub(super) struct Resources<'a, K> {
    /// The plan owns the field table.
    fields: TinyMapView<'a, ResourceKey, Field<K>>,
    /// Explicit selector lookup at the signature boundary.
    named: BTreeMap<&'a str, Target>,
    /// Aggregate definitions shared across the methods of this plan.
    pub(super) banks: Banks,
}

impl<'a, K: ResourceKind> Resources<'a, K> {
    /// Register scalar and aggregate selectors in the same namespace.
    pub(super) fn new(fields: TinyMapView<'a, ResourceKey, Field<K>>) -> Result<Self, String> {
        let mut named = BTreeMap::new();
        let mut banks = Banks::new();
        for (key, field) in fields.iter() {
            if named
                .insert(field.path.as_str(), Target::Field(key))
                .is_some()
            {
                return Err(format!("duplicate resource {}", field.path));
            }
            if let Some(p) = &field.projection {
                let Target::Bank(bank) = *named
                    .entry(&p.base)
                    .or_insert_with(|| Target::Bank(banks.insert(Bank::projected(p))))
                else {
                    return Err(format!("duplicate resource {}", p.base));
                };
                banks[bank].push(p, key)?;
            }
        }
        for bank in banks.values() {
            for key in bank.iter() {
                let projection = fields[*key]
                    .projection
                    .as_ref()
                    .expect("registered bank member");
                if projection.member.total() as usize != bank.len() {
                    return Err(format!("incomplete bank {}", projection.base));
                }
            }
        }
        Ok(Self {
            fields,
            named,
            banks,
        })
    }

    /// Visit each affected resource once, including an explicitly selected bank lane.
    fn keys(&self, target: Target) -> impl Iterator<Item = ResourceKey> + '_ {
        let (scalar, members) = match target {
            Target::Field(key) => (Some(key), &[][..]),
            Target::Bank(key) => (None, &self.banks[key][..]),
        };
        scalar.into_iter().chain(members.iter().copied())
    }

    /// Keep resource names at the selector and standalone dispatch boundaries.
    fn name(&self, target: Target) -> &str {
        match target {
            Target::Field(key) => &self.fields[key].path,
            Target::Bank(key) => &self.banks[key].name,
        }
    }

    /// Check every member before accepting a trigger for a bank.
    fn trigger(&self, name: &str, modal: bool) -> Option<ReactionTrigger<Target>> {
        let accepts = |key| {
            let field = &self.fields[key];
            field.kind.can_trigger(field.child.is_some())
        };
        Some(match name {
            "startup" => ReactionTrigger::Startup,
            "shutdown" => ReactionTrigger::Shutdown,
            "reset" if modal => ReactionTrigger::Reset,
            _ => {
                let target = *self.named.get(name)?;
                if !self.keys(target).all(accepts) {
                    return None;
                }
                ReactionTrigger::Field(target)
            }
        })
    }
}

/// Resolve one callback signature against available resources and any parent reaction.
pub(super) fn callback<R: ParameterRole>(
    owner: TypeId,
    resources: &Resources<'_, R::Kind>,
    index: MethodIndex,
    s: &Signature<'_, R>,
    parent: Option<&ResolvedMethod<R>>,
    info: Availability,
) -> Result<ResolvedMethod<R>, String> {
    let mut triggers: Vec<String> = s.triggers.iter().map(|t| t.to_string()).collect();
    let mut args = Vec::new();
    let mut bindings = Vec::new();
    let fields = resources.fields;
    let mut writes = BTreeSet::new();
    let mut mode = s.mode;
    let deadline = match s.deadline {
        Some((name, response)) => {
            let Some(Target::Field(key)) = resources.named.get(name) else {
                return Err(format!("{}: missing deadline {name}", s.id));
            };
            let Shape::Deadline(nanos) = fields[*key].kind.shape() else {
                return Err(format!("{}: missing deadline {name}", s.id));
            };
            Some((nanos, response))
        }
        None => None,
    };
    if let Some(p) = parent {
        if !triggers.is_empty()
            || !mode.is_empty()
            || deadline.is_some()
            || s.args.iter().any(|a| a.trigger)
        {
            return Err(format!("{}: handler inherits activation", s.id));
        }
        triggers.clone_from(&p.triggers);
        mode = p.mode;
    }
    let modes = fields
        .values()
        .any(|f| matches!(f.kind.shape(), Shape::Modes(_)));
    if !mode.is_empty() && !modes {
        return Err(format!("{}: mode unavailable", s.id));
    }
    for (i, a) in s.args.iter().enumerate() {
        let error = |cause: &str| {
            let path = a.path;
            format!("{} argument {i}: {cause} {path}", s.id)
                .trim_end()
                .to_owned()
        };
        match a.role.access() {
            Access::Invalid => return Err(error("invalid role")),
            Access::Clock if !info.clock => return Err(error("clock unavailable")),
            Access::Bank if !info.bank => return Err(error("bank unavailable")),
            Access::Deadline if (deadline.is_none() && parent.is_none()) || !info.deadline => {
                return Err(error("deadline unavailable"))
            }
            Access::Transition(_) if !modes => return Err(error("no mode group")),
            Access::Read | Access::Write | Access::Presence | Access::Schedule => {
                let (path, target) = bind(resources, a, &mut writes, error)?;
                if a.trigger {
                    triggers.push(path.clone());
                }
                args.push((path, a.role));
                bindings.push(Binding {
                    target: Some(target),
                    required: a.required,
                });
                continue;
            }
            _ => {}
        }
        bindings.push(Binding {
            target: None,
            required: a.required,
        });
        args.push((a.path.into(), a.role));
    }
    if triggers.is_empty() {
        let i = s
            .inferred_trigger
            .ok_or_else(|| format!("{}: select triggers", s.id))?;
        triggers.push(args.get(i).ok_or("invalid trigger position")?.0.clone());
    }
    let activation = triggers
        .iter()
        .map(|t| {
            resources
                .trigger(t, !mode.is_empty())
                .ok_or_else(|| format!("{}: invalid trigger {t}", s.id))
        })
        .collect::<Result<_, _>>()?;
    for (i, (a, (path, _))) in s.args.iter().zip(&args).enumerate() {
        if a.required && (triggers.len() != 1 || triggers[0] != *path) {
            return Err(format!(
                "{} argument {i}: presence not guaranteed for {path}",
                s.id
            ));
        }
    }
    Ok(ResolvedMethod {
        owner,
        index,
        activation,
        bindings,
        id: s.id,
        triggers,
        args,
        mode,
        priority: s.priority,
        effect: s.effect,
        mutable: s.mutable,
        deadline,
        handler: None,
    })
}

/// Select the field or bank for one parameter and check for conflicting writes.
fn bind<R: ParameterRole>(
    resources: &Resources<'_, R::Kind>,
    a: &Parameter<R>,
    writes: &mut BTreeSet<ResourceKey>,
    error: impl Fn(&str) -> String,
) -> Result<(String, Target), String> {
    let fields = resources.fields;
    let accepts = |target| {
        resources.keys(target).all(|key| {
            let field = &fields[key];
            a.role.accepts(field.kind, field.child.is_some())
                && (!a.path.is_empty() || field.child.is_none())
        })
    };
    let target = if a.path.is_empty() {
        // Inference considers each local declaration once, in source order.
        let mut candidates = fields
            .iter()
            .filter_map(|(key, field)| match &field.projection {
                None if !a.bank => Some(Target::Field(key)),
                Some(p) if a.bank && p.member.index() == 0 => {
                    Some(resources.named[p.base.as_ref()])
                }
                _ => None,
            })
            .filter(|target| accepts(*target));
        let first = candidates
            .next()
            .ok_or_else(|| error("unknown or invalid"))?;
        if let Some(second) = candidates.next() {
            let paths = [first, second]
                .into_iter()
                .chain(candidates)
                .map(|t| resources.name(t))
                .collect::<Vec<_>>()
                .join(", ");
            let cause = if a.bank {
                "ambiguous bank"
            } else {
                "ambiguous binding"
            };
            return Err(format!("{} [{paths}]", error(cause)));
        }
        first
    } else {
        resources
            .named
            .get(a.path)
            .copied()
            .filter(|target| matches!(target, Target::Bank(_)) == a.bank && accepts(*target))
            .ok_or_else(|| error("unknown or invalid"))?
    };
    let path = resources.name(target);
    if a.role.access() != Access::Presence
        && resources
            .keys(target)
            .any(|key| fields[key].payload != a.payload)
    {
        return Err(if a.path.is_empty() {
            error(&format!("payload mismatch {path}"))
        } else {
            error("payload mismatch")
        });
    }

    if !matches!(a.role.access(), Access::Read | Access::Presence)
        && resources.keys(target).any(|key| !writes.insert(key))
    {
        return Err(if a.path.is_empty() {
            error(&format!("conflicting writes {path}"))
        } else {
            error("conflicting writes")
        });
    }

    Ok((path.to_owned(), target))
}
