//! PlantUML component diagrams for resolved application topologies.

use super::{ApplicationTopology, ReactionRelationTarget};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

/// Keep canonical names inside a single quoted PlantUML label.
fn label(id: impl ToString) -> String {
    id.to_string()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace(['\r', '\n'], "\\n")
        .replace("]]", "] ]")
        .replace("[[", "[ [")
}

/// Assign numeric aliases to topology elements and render their relationships.
pub(super) fn render(topology: &ApplicationTopology) -> String {
    let mut out = String::from("@startuml\n");
    let mut reactors = BTreeMap::new();
    for (i, (id, reactor)) in topology.reactors().enumerate() {
        reactors.insert(id, i);
        writeln!(out, "component \"{}\" as r{i}", label(id)).unwrap();
        if let Some(parent) = reactor.parent() {
            writeln!(out, "r{} +-- r{i}", reactors[parent]).unwrap();
        }
    }
    let mut ports = BTreeMap::new();
    for (i, (first, last)) in topology.ports_debug_grouped().into_iter().enumerate() {
        let port = topology.port(first).unwrap();
        let name = match last {
            Some(end) => format!("{} .. {}", label(first), label(end)),
            None => label(first),
        };
        writeln!(
            out,
            "rectangle \"{name}\" as p{i} <<{:?}>>",
            port.direction()
        )
        .unwrap();
        writeln!(out, "r{} +-- p{i}", reactors[port.reactor()]).unwrap();
        ports.insert(first, i);
    }
    for (id, port) in topology.ports() {
        if port.bank().is_some() {
            let first = id.parent().unwrap().append_bank_index(0);
            ports.insert(id, ports[&first]);
        }
    }
    let mut actions = BTreeMap::new();
    for (i, (id, action)) in topology.actions().enumerate() {
        actions.insert(id, i);
        writeln!(out, "rectangle \"{}\" as a{i} <<action>>", label(id)).unwrap();
        writeln!(out, "r{} +-- a{i}", reactors[action.reactor()]).unwrap();
    }
    let mut edges = BTreeSet::new();
    for (i, (id, reaction)) in topology.reactions().enumerate() {
        writeln!(out, "rectangle \"{}\" as f{i} <<reaction>>", label(id)).unwrap();
        writeln!(out, "r{} +-- f{i}", reactors[reaction.reactor()]).unwrap();
        for relation in reaction.relations() {
            let target = match relation.target() {
                ReactionRelationTarget::Port(p) => format!("p{}", ports[p]),
                ReactionRelationTarget::Action(a) => format!("a{}", actions[a]),
            };
            let flags = relation.flags();
            if flags.is_trigger() {
                edges.insert(format!("{target} --> f{i} : trigger"));
            }
            if flags.is_use() {
                edges.insert(format!("{target} ..> f{i} : use"));
            }
            if flags.is_effect() {
                edges.insert(format!("f{i} --> {target} : effect"));
            }
        }
    }
    for (_, edge) in topology.connections() {
        let bank = [edge.source(), edge.target()]
            .iter()
            .any(|id| topology.port(id).unwrap().bank().is_some());
        let style = if bank { "[thickness=2]" } else { "" };
        edges.insert(format!(
            "p{} -{style}-> p{}",
            ports[edge.source()],
            ports[edge.target()]
        ));
    }
    for edge in edges {
        writeln!(out, "{edge}").unwrap();
    }
    out.push_str("@enduml\n");
    out
}
