//! Compiler-derived route dependencies for one Enclave.
//!
//! Each canonical route row describes a port endpoint in this Enclave.
//! [`OwnedLocalRoutes`] records which local work can produce or observe events at those endpoints.

use std::collections::BTreeSet;

use super::append_set;
use boomerang_runtime_types::image::{
    ActionIndex, EnclaveImageView, LocalRouteScheduleImage, PortIndex, ReactionIndex, ReactorIndex,
    RouteDependencyImage, RouteDirection, RouteIndex, TimingDomain,
};
use petgraph::{graphmap::DiGraphMap, visit::Reversed};
use tinymap::{SliceRange, TinyMap, TinyMapRef, TinyMapView};

/// Owned dependency tables for every route endpoint in one Enclave.
///
/// An outbound endpoint sends events from a local source port to its paired destination endpoint.
/// An inbound endpoint receives events at a local destination port from its paired source endpoint.
/// The paired endpoint can belong to another Enclave or this Enclave for local feedback.
///
/// Canonical [`RouteImage`](boomerang_runtime_types::image::RouteImage) records supply boundary identities, local ports, directions, and timing.
/// These tables supply the local action, reaction, and reactor dependencies for those records.
/// All keys refer to the same Enclave image.
/// Each dependency row stores ranges into the flattened vectors below.
/// The keys within each range are sorted and unique.
#[derive(Debug, Default)]
pub struct OwnedLocalRoutes {
    /// Flattened inbound endpoint keys that can influence each outbound endpoint in this Enclave.
    pub upstream: Vec<RouteIndex>,
    /// One dependency row per canonical route endpoint, indexed by Enclave-local `RouteIndex`.
    pub routes: TinyMap<RouteIndex, RouteDependencyImage>,
    /// Flattened local actions that can lead to a logical outbound publication.
    pub actions: Vec<ActionIndex>,
    /// Flattened reaction dependencies for logical endpoints, including outbound producers and inbound readers and their consequences.
    pub reactions: Vec<ReactionIndex>,
    /// Flattened reactor sets for inbound endpoints, including transitive local activation and modal-state consequences.
    pub reactors: Vec<ReactorIndex>,
}

impl OwnedLocalRoutes {
    /// Derives route dependency tables for the Enclave described by `view`.
    ///
    /// # Arguments
    ///
    /// - `view`: Checked canonical image of one Enclave. Its route table defines the output row order and local endpoint identities.
    /// - `graph`: Activation graph for that same Enclave, transferred from [`OwnedLocalSchedule::derive`](super::OwnedLocalSchedule::derive).
    ///   Every reaction must appear as a node. Each edge points from a reaction to a reaction that can execute as its consequence.
    ///   Edges include port triggers, action triggers, deadline handlers, and modal activation.
    ///   This method consumes the graph and adds port-read and paired logical-feedback dependencies for route analysis.
    /// - `affected`: Borrowed affected-reactor sets from local activation analysis, indexed directly by Enclave-local `ReactionIndex` keys.
    ///   Each set includes the reaction's owner and every reactor affected through activation or modal-state changes.
    ///   Compute these sets before this method adds route observation edges.
    ///
    /// Returns empty tables when `view` contains no routes.
    /// Returns an error if a flattened range cannot fit in `u32` coordinates.
    pub(super) fn derive(
        view: &EnclaveImageView<'_>,
        mut graph: DiGraphMap<ReactionIndex, ()>,
        affected: TinyMapView<'_, ReactionIndex, BTreeSet<ReactorIndex>>,
    ) -> Result<Self, &'static str> {
        if view.routes().is_empty() {
            return Ok(Self::default());
        }

        let mut readers: TinyMap<PortIndex, BTreeSet<ReactionIndex>> = view
            .ports()
            .keys()
            .map(|port| {
                view.port_triggers(port)
                    .iter()
                    .map(|entry| entry.reaction())
                    .collect()
            })
            .collect();

        for reaction in view.reactions().keys() {
            for port in view.reaction_use_ports(reaction) {
                readers[*port].insert(reaction);
            }
        }

        // A port value affects both its trigger reactions and independently triggered readers.
        for source in view.reactions().keys() {
            for port in view.reaction_effect_ports(source) {
                for target in &readers[*port] {
                    graph.add_edge(source, *target, ());
                }
            }
        }

        // Local logical feedback uses the same reader edges, including non-trigger reads.
        for source in view.routes().values().filter(|row| {
            row.direction() == RouteDirection::Outbound
                && row.timing_domain() == TimingDomain::Logical
        }) {
            if let Some(destination) = view.routes().values().find(|row| {
                row.direction() == RouteDirection::Inbound && row.boundary() == source.boundary()
            }) {
                for reaction in view.reactions().keys().filter(|key| {
                    view.reaction_effect_ports(*key)
                        .contains(&source.local_port())
                }) {
                    for target in &readers[destination.local_port()] {
                        graph.add_edge(reaction, *target, ());
                    }
                }
            }
        }

        let mut traversal = petgraph::visit::Dfs::empty(&graph);
        let mut result = Self {
            routes: TinyMap::with_capacity(view.routes().len()),
            ..Self::default()
        };
        for route in view.routes().values() {
            let port = route.local_port();
            let inbound = route.direction() == RouteDirection::Inbound;
            let logical = route.timing_domain() == TimingDomain::Logical;
            let logical_output = !inbound && logical;
            traversal.reset(&graph);
            let mut reactions = BTreeSet::new();
            match route.direction() {
                RouteDirection::Inbound => {
                    traversal.stack.extend(readers[port].iter().copied());
                    while let Some(reaction) = traversal.next(&graph) {
                        reactions.insert(reaction);
                    }
                }
                RouteDirection::Outbound if logical => {
                    traversal.stack.extend(
                        view.reactions().keys().filter(|reaction| {
                            view.reaction_effect_ports(*reaction).contains(&port)
                        }),
                    );
                    while let Some(reaction) = traversal.next(Reversed(&graph)) {
                        reactions.insert(reaction);
                    }
                }
                RouteDirection::Outbound => {}
            }
            let mut reactors = BTreeSet::new();
            if inbound {
                reactors.insert(view.scopes()[view.ports()[port].scope()].reactor());
                for reaction in &reactions {
                    reactors.extend(&affected[*reaction]);
                }
            }
            let (actions, upstream, shutdown) = if logical_output {
                let actions = view
                    .actions()
                    .keys()
                    .filter(|action| {
                        view.action_triggers(*action)
                            .iter()
                            .any(|trigger| reactions.contains(&trigger.reaction()))
                    })
                    .collect();
                // The producer set includes every ancestor of a port writer.
                // An inbound path reaches a writer exactly when one of its readers belongs to that set.
                let upstream = view
                    .routes()
                    .iter()
                    .filter(|(_, input)| {
                        input.direction() == RouteDirection::Inbound
                            && !readers[input.local_port()].is_disjoint(&reactions)
                    })
                    .map(|(key, _)| key)
                    .collect();
                let shutdown = view
                    .shutdown_reactions()
                    .iter()
                    .any(|entry| reactions.contains(&entry.reaction().reaction()))
                    || view.scopes().keys().any(|scope| {
                        view.scope_shutdown_reactions(scope)
                            .iter()
                            .any(|entry| reactions.contains(&entry.reaction().reaction()))
                    });
                (
                    append_set(&mut result.actions, &actions)?,
                    append_set(&mut result.upstream, &upstream)?,
                    shutdown,
                )
            } else {
                (SliceRange::new(0, 0), SliceRange::new(0, 0), false)
            };
            result.routes.insert(RouteDependencyImage {
                local_source: if inbound && logical {
                    view.routes()
                        .iter()
                        .find(|(_, peer)| {
                            peer.direction() == RouteDirection::Outbound
                                && peer.boundary() == route.boundary()
                        })
                        .map(|(key, _)| key)
                } else {
                    None
                },
                actions,
                upstream,
                shutdown,
                reactions: if logical {
                    append_set(&mut result.reactions, &reactions)?
                } else {
                    SliceRange::new(0, 0)
                },
                reactors: append_set(&mut result.reactors, &reactors)?,
            });
        }

        Ok(result)
    }

    /// Borrows immutable image data without runtime state or allocation.
    pub fn image(&self) -> LocalRouteScheduleImage<'_> {
        LocalRouteScheduleImage {
            routes: TinyMapRef::from_slice(self.routes.as_view().as_slice()),
            upstream: &self.upstream,
            actions: &self.actions,
            reactions: &self.reactions,
            reactors: &self.reactors,
        }
    }
}
