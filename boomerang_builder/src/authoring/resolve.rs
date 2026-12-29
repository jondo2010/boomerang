//! Match reaction parameters to declared resources.

use super::*;
use boomerang_runtime_types::binding::MethodIndex;
use core::any::TypeId;

/// Resolve one callback signature against available resources and any parent reaction.
pub(super) fn callback<R: ParameterRole>(
    owner: TypeId,
    fields: &[Field<R::Kind>],
    index: MethodIndex,
    s: &Signature<'_, R>,
    parent: Option<&Method<R>>,
    info: Availability,
) -> Result<Method<R>, String> {
    let mut triggers: Vec<String> = s.triggers.iter().map(|t| t.to_string()).collect();
    let mut args = Vec::new();
    let mut members = Vec::new();
    let mut writes = std::collections::BTreeSet::new();
    let mut mode = s.mode;
    let deadline = match s.deadline {
        Some((name, response)) => {
            let nanos = fields
                .iter()
                .find_map(|field| match field.kind.shape() {
                    Shape::Deadline(ns) if field.path == name => Some(ns),
                    _ => None,
                })
                .ok_or_else(|| format!("{}: missing deadline {name}", s.id))?;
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
        .iter()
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
                let (path, group) = bind(fields, a, &mut writes, error)?;
                if a.trigger {
                    triggers.push(path.clone());
                }
                args.push((path, a.role));
                members.push(group);
                continue;
            }
            _ => {}
        }
        members.push(Vec::new());
        args.push((a.path.into(), a.role));
    }
    if triggers.is_empty() {
        let i = s
            .inferred_trigger
            .ok_or_else(|| format!("{}: select triggers", s.id))?;
        triggers.push(args.get(i).ok_or("invalid trigger position")?.0.clone());
    }
    for t in &triggers {
        if !(matches!(t.as_str(), "startup" | "shutdown")
            || t == "reset" && !mode.is_empty()
            || fields.iter().any(|f| {
                (f.path == *t || f.projection.as_ref().is_some_and(|(p, _, _)| p == t))
                    && f.kind.can_trigger(f.child.is_some())
            }))
        {
            return Err(format!("{}: invalid trigger {t}", s.id));
        }
    }
    for (i, (a, (path, _))) in s.args.iter().zip(&args).enumerate() {
        if a.required && (triggers.len() != 1 || triggers[0] != *path) {
            return Err(format!(
                "{} argument {i}: presence not guaranteed for {path}",
                s.id
            ));
        }
    }
    Ok(Method {
        owner,
        index,
        required: s.args.iter().map(|a| a.required).collect(),
        id: s.id,
        triggers,
        args,
        members,
        mode,
        priority: s.priority,
        effect: s.effect,
        mutable: s.mutable,
        deadline,
        handler: None,
    })
}

/// Select the field or bank for one parameter and check for conflicting writes.
fn bind<'a, R: ParameterRole>(
    fields: &'a [Field<R::Kind>],
    a: &Parameter<R>,
    writes: &mut std::collections::BTreeSet<&'a str>,
    error: impl Fn(&str) -> String,
) -> Result<(String, Vec<String>), String> {
    let candidates: Vec<_> = fields
        .iter()
        .filter(|f| {
            if !a.role.accepts(f.kind, f.child.is_some()) || a.path.is_empty() && f.child.is_some()
            {
                return false;
            }
            if a.bank {
                return f
                    .projection
                    .as_ref()
                    .is_some_and(|(p, _, _)| a.path.is_empty() || p == a.path);
            }
            if a.path.is_empty() {
                f.projection.is_none()
            } else {
                a.path == f.path
            }
        })
        .collect();
    let Some(first) = candidates.first() else {
        return Err(error("unknown or invalid"));
    };
    let ambiguous = |cause: &str| {
        let paths = candidates
            .iter()
            .map(|f| f.path.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        format!("{} [{paths}]", error(cause))
    };
    let mut group = Vec::new();
    let path = if a.bank {
        let (path, _, width) = first.projection.as_ref().unwrap();
        for (index, field) in candidates.iter().enumerate() {
            if field.projection.as_ref() != Some(&(path.clone(), index, *width)) {
                return Err(ambiguous("ambiguous bank"));
            }
            group.push(field.path.clone());
        }
        if group.len() != *width {
            return Err(error("incomplete bank"));
        }
        path
    } else {
        if candidates.len() != 1 {
            return Err(ambiguous("ambiguous binding"));
        }
        &first.path
    };
    if a.role.access() != Access::Presence && candidates.iter().any(|f| f.payload != a.payload) {
        return Err(if a.path.is_empty() {
            error(&format!("payload mismatch {path}"))
        } else {
            error("payload mismatch")
        });
    }

    if !matches!(a.role.access(), Access::Read | Access::Presence)
        && candidates.iter().any(|f| !writes.insert(f.path.as_str()))
    {
        return Err(if a.path.is_empty() {
            error(&format!("conflicting writes {path}"))
        } else {
            error("conflicting writes")
        });
    }

    Ok((path.clone(), group))
}
