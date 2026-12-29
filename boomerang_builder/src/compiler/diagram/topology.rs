//! Project typed topology records into drawing scopes and stable endpoint aliases.

use super::{child, quote, Diagram, Symbol};
use crate::compiler::{
    ActionId, ActionKind, ApplicationTopology, BankMember, ModeId, PortId, ReactionRelationFlags,
    ReactionRelationTarget, ReactorId, StablePath, StablePathSegment,
};
use std::collections::{BTreeMap, BTreeSet};

/// Use the last authored segment, even for indexed members.
pub(super) fn name(path: &StablePath) -> String {
    path.segments()
        .iter()
        .rev()
        .find_map(|s| match s {
            StablePathSegment::Name(n) => Some(n.to_string()),
            _ => None,
        })
        .unwrap_or_else(|| path.to_string())
}

/// Strip only a validated bank suffix.
fn family(path: &StablePath, bank: Option<BankMember>) -> StablePath {
    if bank.is_some() {
        path.parent().unwrap()
    } else {
        path.clone()
    }
}

/// A folded bank must have identical local ports, triggers, actions and effects.
/// Keep composite and modal members separate until their subtrees can be compared.
fn uniform(t: &ApplicationTopology, members: &[&ReactorId]) -> bool {
    let signature = |id: &ReactorId| {
        let ports = t
            .ports()
            .filter(|(_, p)| p.reactor() == id)
            .map(|(k, p)| {
                (
                    k.path().segments().last().cloned(),
                    name(k.path()),
                    p.direction(),
                    p.bank(),
                    p.declaration_position(),
                )
            })
            .collect::<Vec<_>>();
        let actions = t
            .actions()
            .filter(|(_, a)| a.reactor() == id)
            .map(|(k, a)| (name(k.path()), a.kind(), a.declaration_position()))
            .collect::<Vec<_>>();
        let reactions = t
            .reactions()
            .filter(|(_, r)| r.reactor() == id)
            .map(|(k, r)| {
                let relations = r
                    .relations()
                    .iter()
                    .map(|rel| {
                        let target = match rel.target() {
                            ReactionRelationTarget::Port(p) => {
                                (false, name(p.path()), t.port(p).unwrap().bank())
                            }
                            ReactionRelationTarget::Action(a) => (true, name(a.path()), None),
                        };
                        (target, rel.flags())
                    })
                    .collect::<Vec<_>>();
                (name(k.path()), r.options().clone(), relations)
            })
            .collect::<Vec<_>>();
        (
            t.reactor(id).unwrap().scope_mode(),
            ports,
            actions,
            reactions,
        )
    };
    let first = signature(members[0]);
    members.iter().all(|id| {
        !t.reactors().any(|(_, r)| r.parent() == Some(*id))
            && !t.modes().any(|(_, m)| m.reactor() == *id)
            && signature(id) == first
    })
}

/// Locations shared by the projection passes.
#[derive(Default)]
struct Locations<'a> {
    /// Folded members share their representative's path.
    owners: BTreeMap<&'a ReactorId, String>,
    /// Only representatives emit internal symbols.
    representatives: BTreeSet<&'a ReactorId>,
    /// Mode paths within the enclosing reactor.
    modes: BTreeMap<&'a ModeId, String>,
}

impl Locations<'_> {
    /// Lexical mode membership takes precedence over reactor ownership.
    fn scope(&self, r: &ReactorId, m: Option<&ModeId>) -> String {
        m.map_or(&self.owners[r], |id| &self.modes[id]).clone()
    }
}

/// Select the arrow orientation for a reaction output.
enum Effect {
    /// A port triangle supplies direction.
    Port,
    /// An action can connect across modes.
    Action,
    /// An action in the same row stack needs a vertical return.
    LocalAction,
}

impl Diagram {
    /// Resolve exact endpoints before grouping physical wires.
    pub(super) fn build(t: &ApplicationTopology) -> Self {
        let mut d = Self::default();
        d.scopes.entry(String::new()).or_default();
        let locations = d.hierarchy(t);
        let ports = d.ports(t, &locations);
        let actions = d.actions(t, &locations);
        d.reactions(t, &locations, &ports, &actions);
        d.connections(t, &ports);
        d
    }

    /// Register parents before children, independently of canonical name order.
    fn hierarchy<'a>(&mut self, t: &'a ApplicationTopology) -> Locations<'a> {
        let mut families = BTreeMap::<_, Vec<_>>::new();
        for (id, r) in t.reactors() {
            families
                .entry(family(id.path(), r.bank()))
                .or_default()
                .push(id);
        }
        let mut locations = Locations::default();
        // Resolve explicit ancestry even if canonical identity order differs.
        let mut pending: Vec<_> = families.into_values().collect();
        while !pending.is_empty() {
            let before = pending.len();
            pending.retain(|group| !self.place_family(t, &mut locations, group));
            assert!(pending.len() < before, "validated reactor ancestry");
        }
        locations
    }

    /// Return false when the parent scope still needs a path.
    fn place_family<'a>(
        &mut self,
        t: &'a ApplicationTopology,
        locations: &mut Locations<'a>,
        group: &[&'a ReactorId],
    ) -> bool {
        let Locations {
            owners,
            modes,
            representatives,
        } = locations;
        let r = t.reactor(group[0]).unwrap();
        let parent = match (r.scope_mode(), r.parent()) {
            (Some(m), _) => modes.get(m).cloned(),
            (_, Some(p)) => owners.get(p).cloned(),
            _ => Some(String::new()),
        };
        let Some(parent) = parent else { return false };
        let fold = group.len() > 1 && uniform(t, group);
        for (i, &id) in group.iter().enumerate() {
            if fold && i > 0 {
                owners.insert(id, owners[&group[0]].clone());
                continue;
            }

            let (title, style) = reactor_header(t, id, fold);
            let path = self.add(&parent, "r", title, style);
            self.scopes.get_mut(&path).unwrap().folded = fold;
            owners.insert(id, path.clone());
            representatives.insert(id);
            self.add_modes(t, id, None, &path, modes);
        }

        true
    }

    /// Collapse port families only after resolving their visible reactor.
    fn ports<'a>(
        &mut self,
        t: &'a ApplicationTopology,
        locations: &Locations,
    ) -> BTreeMap<&'a PortId, String> {
        let mut ports = BTreeMap::new();
        let mut visible = BTreeMap::new();
        for (id, p) in t.ports() {
            let parent = locations.scope(p.reactor(), p.mode());
            let base = family(id.path(), p.bank());
            let relative = base
                .segments()
                .strip_prefix(p.reactor().path().segments())
                .unwrap_or(base.segments());
            let key = (parent.clone(), relative.to_vec());
            let next = format!("p{}", visible.len());
            let path = visible.entry(key).or_insert_with(|| {
                let mut label = name(id.path());
                if let Some(b) = p.bank() {
                    label += &format!("[{}]", b.total());
                }
                self.scopes.get_mut(&parent).unwrap().ports.push((
                    p.declaration_position(),
                    next.clone(),
                    p.direction(),
                    label,
                    p.bank().is_some(),
                ));
                child(&parent, &next)
            });
            ports.insert(id, path.clone());
        }
        ports
    }

    /// Keep lifecycle references local to each consuming scope.
    fn actions<'a>(
        &mut self,
        t: &'a ApplicationTopology,
        locations: &Locations,
    ) -> BTreeMap<&'a ActionId, String> {
        let mut actions = BTreeMap::new();
        for (i, (id, a)) in t.actions().enumerate() {
            if !locations.representatives.contains(a.reactor()) {
                continue;
            }
            let parent = locations.scope(a.reactor(), a.mode());
            let key = format!("a{i}");
            let label = name(id.path());
            let mut width = 24;
            let consumers = t.reactions().filter(|(_, r)| {
                r.relations().iter().any(|rel| {
                    (rel.flags().is_trigger() || rel.flags().is_use())
                        && matches!(rel.target(), ReactionRelationTarget::Action(k) if k == id)
                })
            });
            let shape = match a.kind() {
                ActionKind::Startup | ActionKind::Shutdown => {
                    // A lifecycle event belongs to the reactor. Draw a local reference
                    // in each consuming scope so it never needs a cross-mode wire.
                    let startup = a.kind() == ActionKind::Startup;
                    let ty = if startup { "start" } else { "stop" };
                    let users = consumers
                        .map(|(_, r)| locations.scope(r.reactor(), r.options().mode()))
                        .collect::<BTreeSet<_>>();
                    for user in users {
                        self.scopes.get_mut(&user).unwrap().actions.push(Symbol {
                            order: (if startup { 0 } else { 2 }, a.declaration_position()),
                            modal_row: None,
                            key: key.clone(),
                            shape: format!("|{ty}#{key}|"),
                            width,
                        });
                    }
                    actions.insert(id, key);
                    continue;
                }
                ActionKind::Timer { offset, period } => {
                    let mut text = format!("{label}  ·  {}", offset.unwrap_or_default());
                    if let Some(period) = period {
                        text += &format!(" / {period}");
                    }
                    width = 32.max(text.chars().count() * 8);
                    format!("|block| {{ direction: column; gap: 4; }} [\n|icon#{key}| \"clock\" {{ width: 32; stroke: --rust; fill: --peach; }}\n{} {{color: --rust; font-size: 12;}}\n]",quote(&text))
                }
                kind => {
                    let (symbol, delay) = match kind {
                        ActionKind::Logical { minimum_delay } => ("L", minimum_delay),
                        ActionKind::Physical { minimum_delay } => ("P", minimum_delay),
                        _ => unreachable!(),
                    };
                    let suffix = delay.map(|x| format!(" +{x}")).unwrap_or_default();
                    width = 54 + (label.chars().count() + suffix.len()) * 9;
                    format!("|box#{key}| {} {{padding: 6; fill: --peach; color: --rust; stroke: --rust;}}",quote(&format!("{symbol}  {label}{suffix}")))
                }
            };
            self.scopes.get_mut(&parent).unwrap().actions.push(Symbol {
                order: (1, a.declaration_position()),
                modal_row: consumers
                    .filter(|(_, r)| r.options().mode().is_some())
                    .map(|(_, r)| r.declaration_position())
                    .min(),
                key: key.clone(),
                shape,
                width,
            });
            actions.insert(id, child(&parent, &key));
        }
        actions
    }

    /// Draw reactions in source order, including their declared transition.
    fn reactions(
        &mut self,
        t: &ApplicationTopology,
        locations: &Locations,
        ports: &BTreeMap<&PortId, String>,
        actions: &BTreeMap<&ActionId, String>,
    ) {
        let modal = t.modes().map(|(_, m)| m.reactor()).collect::<BTreeSet<_>>();
        let mut counts = BTreeMap::new();
        for (_, r) in t.reactions() {
            *counts.entry(r.reactor()).or_insert(0usize) += 1;
        }
        for (i, (id, r)) in t.reactions().enumerate() {
            if !locations.representatives.contains(r.reactor()) {
                continue;
            }
            let parent = locations.scope(r.reactor(), r.options().mode());
            let key = format!("f{i}");
            let path = child(&parent, &key);
            let mut title = name(id.path());
            if counts[r.reactor()] > 1 {
                title = format!("{}   {title}", r.declaration_position() + 1);
            }
            if let Some(tr) = r.options().transition() {
                title += &format!("  ·  {:?} {}", tr.kind(), name(tr.target().path()));
            }
            self.scopes.get_mut(&parent).unwrap().reactions.push((
                r.declaration_position(),
                key,
                title,
            ));
            for rel in r.relations() {
                let reference;
                let (target, trigger) = match rel.target() {
                    ReactionRelationTarget::Port(p) => (&ports[p], "--"),
                    ReactionRelationTarget::Action(a) => match t.action(a).unwrap().kind() {
                        ActionKind::Startup | ActionKind::Shutdown => {
                            reference = child(&parent, &actions[a]);
                            (&reference, "--")
                        }
                        ActionKind::Timer { .. } => (&actions[a], "--"),
                        _ => (&actions[a], "-->"),
                    },
                };
                let action = matches!(rel.target(), ReactionRelationTarget::Action(_));
                let same_scope = target.rsplit_once('.').map(|p| p.0) == Some(parent.as_str());
                let effect = match (action, same_scope) {
                    (false, _) => Effect::Port,
                    (true, true) if !modal.contains(r.reactor()) => Effect::LocalAction,
                    _ => Effect::Action,
                };
                self.dependency(&path, target, trigger, effect, rel.flags());
            }
        }
    }

    /// Trigger and read flags share one incoming wire. Effects travel in reverse.
    fn dependency(
        &mut self,
        path: &str,
        target: &str,
        trigger: &str,
        effect: Effect,
        flags: ReactionRelationFlags,
    ) {
        if flags.is_trigger() || flags.is_use() {
            self.link(
                target,
                path,
                if flags.is_trigger() { trigger } else { "---" },
                " .dep",
            );
        }
        if !flags.is_effect() {
            return;
        }
        match effect {
            Effect::Port => self.link(path, target, "--", " .dep"),
            Effect::Action => self.link(path, target, "-->", " .dep"),
            Effect::LocalAction => self.link(
                &format!("{path}:left"),
                &format!("{target}:right"),
                "-->",
                " .dep",
            ),
        }
    }

    /// Mode ownership follows lexical scope, independent of enabled mode sets.
    fn add_modes<'a>(
        &mut self,
        t: &'a ApplicationTopology,
        r: &ReactorId,
        parent: Option<&ModeId>,
        at: &str,
        map: &mut BTreeMap<&'a ModeId, String>,
    ) {
        for (id, m) in t
            .modes()
            .filter(|(_, m)| m.reactor() == r && m.parent() == parent)
        {
            let mut title = name(id.path());
            if m.is_initial() {
                title += "   ·   initial mode";
            }
            let path = self.add(
                at,
                "m",
                title,
                if m.is_initial() { "" } else { "fill: --card;" },
            );
            map.insert(id, path.clone());
            self.add_modes(t, r, Some(id), &path, map);
        }
    }
}

/// A single root carries the application name. Other frames carry local names.
fn reactor_header(t: &ApplicationTopology, id: &ReactorId, fold: bool) -> (String, &'static str) {
    let r = t.reactor(id).unwrap();
    let mut title = name(id.path());
    if let Some(b) = r.bank() {
        title += &format!("[{}]", if fold { b.total() } else { b.index() });
    }
    if r.parent().is_none() && t.reactors().filter(|(_, r)| r.parent().is_none()).count() == 1 {
        title = format!("{}   /   {title}", t.application_id());
    }
    let style = if fold {
        "multiple: 7; fill: --mist;"
    } else if r.parent().is_none() {
        "fill: --paper;"
    } else if t.reactors().any(|(_, c)| c.parent() == Some(id)) {
        "fill: --mist;"
    } else {
        ""
    };
    (title, style)
}
