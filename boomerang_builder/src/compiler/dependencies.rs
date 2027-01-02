//! Project possible causal flow from expanded reactions onto the deferred root interfaces.
use super::*;
use boomerang_runtime_types::time::Tag;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

/// Ordered scheduler delays between two stable root ports. An empty sequence preserves the tag.
pub struct RootRelation {
    /// Input consumed by this implementation.
    pub input: PortId,
    /// Output that can depend on the input.
    pub output: PortId,
    /// Guaranteed steps on the earliest path.
    pub delays: Vec<Duration>,
}

/// Delayed transfers and opaque shared state within the selected implementations.
#[derive(Default)]
pub(super) struct Influence<N>(BTreeMap<N, Vec<(N, Option<Duration>)>>);

impl<N: Ord + Copy> Influence<N> {
    /// None preserves the tag. Some(ZERO) requires a scheduler microstep.
    pub(super) fn add(&mut self, from: N, to: N, delay: Option<Duration>) {
        self.0.entry(from).or_default().push((to, delay));
    }

    /// Delay transforms preserve order. The first settled arrival dominates all later visits.
    pub(super) fn earliest(
        &self,
        start: N,
        tag: Tag,
    ) -> Result<BTreeMap<N, (Tag, Vec<Duration>)>, TopologyAuthoringError> {
        let mut pending = BTreeSet::from([(tag, start, Vec::new())]);
        let mut settled = BTreeMap::new();
        while let Some((at, node, steps)) = pending.pop_first() {
            let std::collections::btree_map::Entry::Vacant(entry) = settled.entry(node) else {
                continue;
            };
            for &(next, delay) in self.0.get(&node).into_iter().flatten() {
                let mut path = steps.clone();
                let mut arrival = at;
                if let Some(delay) = delay {
                    arrival = at
                        .checked_delay(delay)
                        .map_err(|_| TopologyAuthoringError::DelayOverflow)?;
                    path.push(delay);
                }
                pending.insert((arrival, next, path));
            }
            entry.insert((at, steps));
        }
        Ok(settled)
    }
}

/// A reactor represents every callback that can observe its opaque state, across tags and modes.
#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
enum Node<'a> {
    /// Declared read or write.
    Port(&'a PortId),
    /// Scheduled activation.
    Action(&'a ActionId),
    /// Callback state shared by one reactor.
    State(&'a ReactorId),
}

impl deferred::Boundary {
    /// Preserve implementation identities under declared roots. Exclude auxiliary providers.
    pub fn implementations(
        &self,
        app: &crate::authoring::AuthoredApplication,
    ) -> BTreeMap<ComponentInstanceId, ImplementationId> {
        app.selections
            .iter()
            .filter(|binding| {
                self.roots.iter().any(|root| {
                    binding
                        .component()
                        .path()
                        .segments()
                        .starts_with(root.path().segments())
                })
            })
            .map(|binding| {
                (
                    binding.component().clone(),
                    binding.implementation().clone(),
                )
            })
            .collect()
    }

    /// Project only the selected implementations. Keep root links separate for later cuts.
    pub fn relations(
        &self,
        graph: &ApplicationTopology,
    ) -> Result<Vec<RootRelation>, TopologyAuthoringError> {
        use Node::*;
        let mut flow = Influence(BTreeMap::new());
        let mut inputs = BTreeSet::new();
        let mut outputs = BTreeSet::new();
        let mut links = BTreeSet::new();
        for edge in &self.edges {
            let (source, target) = (edge.link.source(), edge.link.destination());
            links.insert((source, target));
            if self.roots.contains(&edge.to) {
                inputs.insert(target);
            }
            if self.roots.contains(&edge.from) {
                outputs.insert(source);
            }
        }
        for (_, link) in graph.connections() {
            if !links.contains(&(link.source(), link.target())) {
                flow.add(
                    Port(link.source()),
                    Port(link.target()),
                    connection_delay(link.semantics()),
                );
            }
        }
        for (_, reaction) in graph.reactions() {
            let state = State(reaction.reactor());
            for relation in reaction.relations() {
                let (target, delay) = match relation.target() {
                    ReactionRelationTarget::Port(port) => (Port(port), None),
                    ReactionRelationTarget::Action(id) => {
                        let delay = match graph.action(id).expect("validated action").kind() {
                            ActionKind::Logical { minimum_delay } => Some(
                                minimum_delay
                                    .unwrap_or_default()
                                    .try_into()
                                    .map_err(|_| TopologyAuthoringError::DelayOverflow)?,
                            ),
                            _ => None,
                        };
                        (Action(id), delay)
                    }
                };
                if relation.flags().is_trigger() || relation.flags().is_use() {
                    flow.add(target, state, None);
                }
                if relation.flags().is_effect() {
                    flow.add(state, target, delay);
                }
            }
        }
        // A transition can also suppress or enable reactions in a nested mode.
        for (id, reactor) in graph.reactors() {
            let mut owner = Some(reactor);
            while let Some(ancestor) = owner {
                if let Some(scope) = ancestor.scope_mode() {
                    flow.add(
                        State(graph.mode(scope).expect("validated mode").reactor()),
                        State(id),
                        None,
                    );
                }
                owner = ancestor.parent().and_then(|parent| graph.reactor(parent));
            }
        }
        let mut relations = Vec::new();
        for input in inputs {
            for (node, (_, delays)) in flow.earliest(Port(input), Tag::ZERO)? {
                if let Port(output) = node {
                    if outputs.contains(output) {
                        relations.push(RootRelation {
                            input: input.clone(),
                            output: output.clone(),
                            delays,
                        });
                    }
                }
            }
        }
        Ok(relations)
    }
}

/// Port aliasing treats zero as immediate. Only a positive logical transfer imposes a delay.
pub fn connection_delay(semantics: ConnectionSemantics) -> Option<Duration> {
    match semantics {
        ConnectionSemantics::Logical { after: Some(delay) } if delay.is_positive() => {
            Some(delay.unsigned_abs())
        }
        _ => None,
    }
}
