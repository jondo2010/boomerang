//! Compile same-tag execution precedence for one Enclave.
//!
//! Ordinary lowering retains port-trigger levels. Portable lowering also orders shared reactor
//! state and every possible body or deadline-handler access. It emits the resulting levels into
//! the canonical image before slicing. Runtime dispatch consumes those levels without rebuilding
//! this graph. Delayed action activation and route progress remain separate compiler analyses.
//!
//! Required dataflow and authored state precedence establish the initial DAG. Remaining writer
//! and mode-scope conflicts follow a deterministic topological order. These additional edges never
//! reverse a dependency. Equal-level eligible invocations therefore have no conflicting footprint.

use super::{
    canonical_identity_text, ApplicationTopology, CompileError, PortId, Reaction, ReactionId,
    ReactorId, StableEnclaveId,
};
use crate::compiler::{local::policy::Policies, ModeId, ReactionRelationTarget};
use petgraph::{graphmap::DiGraphMap, Direction};
use std::collections::{BTreeMap, BTreeSet};

#[cfg(test)]
mod test;

/// A required ordering edge inside a rejected same-tag reaction cycle.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct ReactionPrecedence {
    /// Reaction that must execute first.
    pub before: ReactionId,
    /// Reaction that must execute afterward.
    pub after: ReactionId,
    /// Static relationship that imposes this order.
    pub cause: PrecedenceCause,
}

/// Static reason for ordering two reaction invocations.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum PrecedenceCause {
    /// A producer must precede a reader or a recorded provider that depends on this port.
    Port(PortId),
    /// Priority and declaration order serialize this reactor's state access.
    ReactorState(ReactorId),
}

/// Reaction precedence graph with all reasons for each edge.
type Graph<'a> = DiGraphMap<&'a ReactionId, BTreeSet<PrecedenceCause>>;

/// Complete possible port access and mode effects for one selected invocation.
#[derive(Default)]
struct Footprint<'a> {
    /// Canonical ports read by the body or its replacement.
    reads: BTreeSet<&'a PortId>,
    /// Body trigger ports, which retain same-tag self-cycle detection.
    triggers: BTreeSet<&'a PortId>,
    /// Canonical ports written by either callback alternative.
    writes: BTreeSet<&'a PortId>,
    /// Target modes of possible transitions.
    transitions: BTreeSet<&'a ModeId>,
    /// Invocation activation scopes, including portable mode ancestry.
    scopes: Vec<ModeId>,
}

/// Computes final dependency levels from topology and already resolved portable policies.
pub(super) fn levels(
    topology: &ApplicationTopology,
    enclave: &StableEnclaveId,
    reactions: &[(&ReactionId, &Reaction)],
    ports: &BTreeMap<PortId, PortId>,
    policies: Option<&Policies>,
    providers: &[crate::compiler::deferred::RecordedProvider],
) -> Result<BTreeMap<ReactionId, u32>, CompileError> {
    let mut graph = Graph::new();
    let by_id = reactions.iter().copied().collect::<BTreeMap<_, _>>();
    let mut footprints = BTreeMap::new();
    for &(id, reaction) in reactions {
        graph.add_node(id);
        let mut footprint = Footprint {
            scopes: enclosing_modes(topology, reaction, policies.is_some()),
            ..Default::default()
        };
        let handler = policies
            .and_then(|policies| policies[id].handler())
            .map(|id| topology.reaction(id).expect("resolved handler exists"));
        for alternative in std::iter::once(reaction).chain(handler) {
            for relation in alternative.relations() {
                let ReactionRelationTarget::Port(port) = relation.target() else {
                    // Scheduling an action advances the tag, including zero-delay actions.
                    continue;
                };
                let canonical = &ports[port];
                if relation.flags().is_effect() {
                    footprint.writes.insert(canonical);
                }
                if relation.flags().is_trigger()
                    || (policies.is_some() && relation.flags().is_use())
                {
                    footprint.reads.insert(canonical);
                }
                if alternative.id() == id && relation.flags().is_trigger() {
                    footprint.triggers.insert(canonical);
                }
            }
            if let Some(transition) = alternative.options().transition() {
                footprint.transitions.insert(transition.target());
            }
        }
        footprints.insert(id, footprint);
    }

    let compatible = |left, right| {
        !mutually_exclusive(
            topology,
            &footprints[&left].scopes,
            &footprints[&right].scopes,
            policies.is_some(),
        )
    };
    let mut producers = BTreeMap::<&PortId, Vec<&ReactionId>>::new();
    let mut readers = BTreeMap::<&PortId, Vec<&ReactionId>>::new();
    for (&id, footprint) in &footprints {
        for &port in &footprint.writes {
            producers.entry(port).or_default().push(id);
        }
        for &port in &footprint.reads {
            readers.entry(port).or_default().push(id);
        }
    }
    for (&port, writers) in &producers {
        for &before in writers {
            for &after in readers.get(port).into_iter().flatten() {
                // A callback's staged write does not precede its own non-triggering read.
                if before == after && !footprints[before].triggers.contains(port) {
                    continue;
                }
                if compatible(before, after) {
                    add_edge(
                        &mut graph,
                        before,
                        after,
                        PrecedenceCause::Port(port.clone()),
                    );
                }
            }
        }
    }

    // Only impose precedence. The provider still wakes exclusively on its recorded tags.
    for provider in providers {
        let Some((&after, _)) = by_id.get_key_value(&provider.reaction) else {
            return Err(CompileError::InvalidDeployment {
                message: format!(
                    "missing provider {} for {}",
                    provider.reaction, provider.delivery
                ),
            });
        };
        for publication in &provider.prerequisites {
            let Some(port) = ports.get(publication) else {
                return Err(CompileError::InvalidDeployment {
                    message: format!(
                        "missing publication {publication} required by {}",
                        provider.delivery
                    ),
                });
            };
            // Include every writer, even if its mode is inactive or its body publishes nothing.
            for &before in producers.get(port).into_iter().flatten() {
                add_edge(
                    &mut graph,
                    before,
                    after,
                    PrecedenceCause::Port(publication.clone()),
                );
            }
        }
    }

    if let Some(policies) = policies {
        let mut owners = BTreeMap::<&ReactorId, Vec<&ReactionId>>::new();
        for &(id, reaction) in reactions {
            owners.entry(reaction.reactor()).or_default().push(id);
        }
        for (reactor, mut members) in owners {
            members.sort_by_key(|id| (policies[*id].priority, by_id[id].declaration_position()));
            for (position, &before) in members.iter().enumerate() {
                for &after in &members[position + 1..] {
                    if compatible(before, after) {
                        add_edge(
                            &mut graph,
                            before,
                            after,
                            PrecedenceCause::ReactorState(reactor.clone()),
                        );
                    }
                }
            }
        }
    }

    let order = topological_order(&graph, enclave, policies)?;
    if policies.is_some() {
        let positions = order
            .iter()
            .enumerate()
            .map(|(position, &id)| (id, position))
            .collect::<BTreeMap<_, _>>();
        // Inspect shared-writer groups and transition scopes, not every independent reaction pair.
        let mut order_conflict = |left, right| {
            if left != right && compatible(left, right) {
                let (before, after) = if positions[left] < positions[right] {
                    (left, right)
                } else {
                    (right, left)
                };
                // Cycle diagnostics are complete. Level assignment reads only the edges.
                graph.add_edge(before, after, BTreeSet::new());
            }
        };
        for writers in producers.values() {
            for (position, &left) in writers.iter().enumerate() {
                for &right in &writers[position + 1..] {
                    order_conflict(left, right);
                }
            }
        }
        for (&left, footprint) in &footprints {
            for &target in &footprint.transitions {
                for (&right, peer) in &footprints {
                    if peer.scopes.contains(target) {
                        order_conflict(left, right);
                    }
                }
            }
        }
    }
    let mut levels = reactions
        .iter()
        .map(|(id, _)| ((*id).clone(), 0u32))
        .collect::<BTreeMap<_, _>>();
    for before in order {
        for after in graph.neighbors(before) {
            let next =
                levels[before]
                    .checked_add(1)
                    .ok_or_else(|| CompileError::ResourceOverflow {
                        enclave: enclave.clone(),
                        resource: "reaction dependency level",
                    })?;
            let level = levels.get_mut(after).expect("graph reaction has a level");
            *level = (*level).max(next);
        }
    }
    Ok(levels)
}

/// Retains all causes when several relationships require the same edge.
fn add_edge<'a>(
    graph: &mut Graph<'a>,
    before: &'a ReactionId,
    after: &'a ReactionId,
    cause: PrecedenceCause,
) {
    if let Some(causes) = graph.edge_weight_mut(before, after) {
        causes.insert(cause);
    } else {
        graph.add_edge(before, after, BTreeSet::from([cause]));
    }
}

/// Orders the ready frontier by priority and canonical identity without reversing dependencies.
fn topological_order<'a>(
    graph: &Graph<'a>,
    enclave: &StableEnclaveId,
    policies: Option<&Policies>,
) -> Result<Vec<&'a ReactionId>, CompileError> {
    if petgraph::algo::is_cyclic_directed(graph) {
        let mut reactions = BTreeSet::new();
        let mut dependencies = BTreeSet::new();
        for component in petgraph::algo::kosaraju_scc(graph) {
            if component.len() == 1 && !graph.contains_edge(component[0], component[0]) {
                continue;
            }
            let members = component.into_iter().collect::<BTreeSet<_>>();
            for &before in &members {
                reactions.insert(before.clone());
                for after in graph
                    .neighbors(before)
                    .filter(|after| members.contains(after))
                {
                    for cause in &graph[(before, after)] {
                        dependencies.insert(ReactionPrecedence {
                            before: before.clone(),
                            after: after.clone(),
                            cause: cause.clone(),
                        });
                    }
                }
            }
        }
        let mut reactions = reactions.into_iter().collect::<Vec<_>>();
        reactions.sort_by_cached_key(canonical_identity_text);
        return Err(CompileError::ReactionCycle {
            enclave: enclave.clone(),
            reactions: reactions.into_boxed_slice(),
            dependencies: dependencies.into_iter().collect(),
        });
    }
    let mut remaining = graph
        .nodes()
        .map(|id| {
            (
                id,
                graph.neighbors_directed(id, Direction::Incoming).count(),
            )
        })
        .collect::<BTreeMap<_, _>>();
    let rank = |id: &'a ReactionId| {
        (
            policies.map_or(0, |policies| policies[id].priority),
            canonical_identity_text(id),
            id,
        )
    };
    let mut ready = remaining
        .iter()
        .filter(|(_, count)| **count == 0)
        .map(|(&id, _)| rank(id))
        .collect::<BTreeSet<_>>();
    let mut order = Vec::with_capacity(graph.node_count());
    while let Some((_, _, id)) = ready.pop_first() {
        order.push(id);
        for next in graph.neighbors(id) {
            let count = remaining.get_mut(next).unwrap();
            *count -= 1;
            if *count == 0 {
                ready.insert(rank(next));
            }
        }
    }
    Ok(order)
}

/// Tests invocation activation guards, never a replacement handler's independent mode guard.
fn mutually_exclusive(
    topology: &ApplicationTopology,
    left: &[ModeId],
    right: &[ModeId],
    portable: bool,
) -> bool {
    left.iter().any(|left| {
        right.iter().any(|right| {
            let left_mode = topology.mode(left).expect("validated mode");
            let right_mode = topology.mode(right).expect("validated mode");
            left != right
                && left_mode.reactor() == right_mode.reactor()
                && (!portable || left_mode.parent() == right_mode.parent())
        })
    })
}

/// Collects direct and structurally inherited activation scopes, with portable mode ancestry.
fn enclosing_modes(
    topology: &ApplicationTopology,
    reaction: &Reaction,
    include_ancestors: bool,
) -> Vec<ModeId> {
    let mut modes = reaction
        .options()
        .mode()
        .cloned()
        .into_iter()
        .collect::<Vec<_>>();
    let mut reactor = topology.reactor(reaction.reactor());
    while let Some(current) = reactor {
        modes.extend(current.scope_mode().cloned());
        reactor = current.parent().and_then(|parent| topology.reactor(parent));
    }
    if include_ancestors {
        for mode in modes.clone() {
            let mut parent = topology.mode(&mode).and_then(|mode| mode.parent());
            while let Some(id) = parent {
                if !modes.contains(id) {
                    modes.push(id.clone());
                }
                parent = topology.mode(id).and_then(|mode| mode.parent());
            }
        }
    }
    modes
}
