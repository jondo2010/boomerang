//! Portable compiler policies and activation companions for one Enclave.
//!
//! [`ResolvedDeployment::lower_portable`](crate::compiler::ResolvedDeployment::lower_portable) resolves
//! stable reaction policies before it computes same-tag access levels. It then derives these
//! companions from the completed canonical image. Generated applications borrow the resulting
//! bounded tables during setup and execution. This module contains no executing scheduler.
//!
//! The activation graph follows delayed actions, deadline replacements, and modal consequences.
//! Route analysis extends that graph with input readers and route observations. These graphs
//! identify affected reactors and progress obligations. They do not certify parallel state access;
//! `compiler/lower/schedule.rs` establishes that separate proof before image construction.

use super::{ComponentInstanceId, OwnedEnclaveImage};
use crate::ReactionSlotId;
use boomerang_runtime_types::image::{
    DeadlineMissImage, EnclaveImageView, LocalCapacityImage, LocalRouteScheduleImage,
    LocalScheduleImage, LocalScheduleView, ReactionIndex, ReactionPolicyImage, ReactorIndex,
    ScopeImage, ScopeIndex, StartDeadlineImage,
};
use petgraph::{graphmap::DiGraphMap, visit::Dfs};
use std::collections::{BTreeMap, BTreeSet};
use tinymap::{SliceRange, TinyMap, TinyMapRef, TinyMapView};

#[cfg(test)]
mod test;

pub(crate) mod policy;
mod routes;
pub use routes::OwnedLocalRoutes;

/// A stable declaration-level deadline response resolved by the host compiler.
pub type PortableDeadlineMiss = boomerang_runtime_types::image::DeadlineMiss<ReactionSlotId>;

/// A latest physical start relative to the mapped logical tag.
#[derive(Clone, Debug)]
pub struct PortableDeadline {
    /// Relative start threshold in nanoseconds.
    pub relative_nanos: u64,
    /// Explicit miss response; absence is an unresolved configuration error.
    pub on_miss: Option<PortableDeadlineMiss>,
}

/// Host policy keyed by stable component and descriptor reaction identity.
#[derive(Clone, Debug, Default)]
pub struct PortableReactionPolicy {
    /// Lower values select earlier eligible reactions.
    pub priority: u32,
    /// No deadline means no timing-policy requirement.
    pub deadline: Option<PortableDeadline>,
}

/// Compiler-owned scheduling data for one Enclave.
///
/// The compiler builds these tables before target initialization.
/// Generated applications borrow them as immutable image data.
/// This type stores scheduling rules and capacities, not an executing scheduler or mutable runtime state.
/// All keys and ranges refer to the same Enclave's canonical image.
///
/// Reaction policies define priorities and deadline responses.
/// Action and reaction rows select affected reactors through ranges into [`Self::dependants`].
/// Each range contains sorted, unique reactor keys.
/// [`Self::routes`] owns the additional event-producer and event-observer tables for canonical route endpoints.
#[derive(Debug)]
pub struct OwnedLocalSchedule {
    /// Owned producer and observer dependencies for each canonical route endpoint.
    pub routes: OwnedLocalRoutes,
    /// One priority and deadline policy per Enclave-local `ReactionIndex`.
    pub reactions: Vec<ReactionPolicyImage>,
    /// One range into `dependants` per Enclave-local `ActionIndex`, listing reactors affected by that action.
    pub action_dependants: Vec<SliceRange<ReactorIndex>>,
    /// One range into `dependants` per Enclave-local `ReactionIndex`, listing reactors affected by that reaction.
    pub reaction_dependants: Vec<SliceRange<ReactorIndex>>,
    /// Flattened affected-reactor keys. Each action or reaction range contains sorted, unique keys.
    pub dependants: Vec<ReactorIndex>,
    /// Resource capacities for local events, admissions, command storage, and work accounting.
    pub capacities: LocalCapacityImage,
}

impl OwnedLocalSchedule {
    /// Computes inverse rank tables for sequential dispatch of eligible reactions.
    /// The first table maps a reaction to its rank. The second maps a rank to its reaction.
    pub fn reaction_ranks(&self, enclave: &OwnedEnclaveImage) -> (Vec<u32>, Vec<ReactionIndex>) {
        let reactions = enclave.reactions();
        let mut order: Vec<_> = reactions.keys().collect();
        order.sort_unstable_by_key(|&key| {
            (
                self.reactions[key.as_u32() as usize].rank(&reactions[key]),
                key,
            )
        });
        let mut ranks = vec![0; order.len()];
        for (rank, &reaction) in order.iter().enumerate() {
            ranks[reaction.as_u32() as usize] = rank as u32;
        }
        (ranks, order)
    }

    /// Builds scheduling tables from one canonical Enclave before target initialization.
    ///
    /// # Arguments
    ///
    /// - `enclave`: Host-owned image of one Enclave, including canonical keys, bindings, routes, and storage bounds.
    ///   Every output key refers to this image. The caller retains ownership of the image.
    /// - `options`: Bounded execution resources. Stable policies were resolved before schedule analysis.
    ///   The caller retains ownership of these options.
    /// - `policies`: Complete resolved policies over this Enclave's reaction keys.
    ///   Lowering translates the same policies that it used for the access schedule.
    ///
    /// This method derives activation consequences without resolving policies or recomputing execution levels.
    /// It follows port triggers, action triggers, deadline handlers, and modal activation to collect affected reactors.
    /// Modal consequences include reactor owners without callbacks.
    /// It finishes local activation tables before route analysis adds reader and paired logical-feedback dependencies.
    /// It then validates the resulting local and route tables against the canonical image.
    ///
    /// The result owns all generated scheduling data and borrows no argument.
    /// Canonical key order and sorted dependency sets give deterministic table indexing.
    /// Generated applications borrow immutable views of these tables.
    /// This method executes no target initializer or reaction callback.
    ///
    /// # Errors
    ///
    /// Returns an error for zero resource options, combined command-capacity overflow, or an invalid canonical image.
    /// Returns an error if a flattened range exceeds `u32` coordinates or the resulting scheduling tables fail validation.
    pub(crate) fn derive(
        enclave: &OwnedEnclaveImage,
        options: &PortableOptions,
        policies: TinyMapView<'_, ReactionIndex, ReactionPolicyImage>,
    ) -> Result<Self, &'static str> {
        options.validate()?;
        enclave.with_image(|raw| {
            let view = EnclaveImageView::new(raw).map_err(|_| "invalid canonical Enclave")?;
            let active_invocations = if options.infer_parallel_lanes {
                let mut owners_by_level = BTreeMap::<_, BTreeSet<_>>::new();
                for (key, reaction) in view.reactions().iter() {
                    if !reaction.external_effect() && policies[key].deadline.is_none() {
                        owners_by_level
                            .entry(reaction.dependency_level())
                            .or_default()
                            .insert(reaction.reactor());
                    }
                }
                let lanes = owners_by_level
                    .values()
                    .map(BTreeSet::len)
                    .max()
                    .unwrap_or(1);
                let lanes = u32::try_from(lanes).map_err(|_| "parallel lane count overflow")?;
                options.validate_command_capacity(lanes)?;
                lanes
            } else {
                options.active_invocations
            };
            let mut graph = DiGraphMap::<ReactionIndex, ()>::new();
            // Isolated reactions retain their own reactor seeds and route producer identity.
            for reaction in view.reactions().keys() {
                graph.add_node(reaction);
            }
            let mut seeds = view
                .reactions()
                .values()
                .map(|r| BTreeSet::from([r.reactor()]))
                .collect::<TinyMap<ReactionIndex, _>>();
            for (key, reaction) in view.reactions().iter() {
                for port in view.reaction_effect_ports(key) {
                    for trigger in view.port_triggers(*port) {
                        graph.add_edge(key, trigger.reaction(), ());
                    }
                }
                for action in view.reaction_actions(key) {
                    for trigger in view.action_triggers(*action) {
                        graph.add_edge(key, trigger.reaction(), ());
                    }
                }
                if let Some(StartDeadlineImage {
                    on_miss: DeadlineMissImage::Handler(handler),
                    ..
                }) = policies[key].deadline
                {
                    graph.add_edge(key, handler, ());
                }
                if let Some(effect) = reaction.mode_effect() {
                    let target = view.modes()[effect.target].scope();
                    seeds[key].extend(modal_owners(
                        view.scopes(),
                        view.scope_descendants(target),
                        target,
                    ));
                    let mut scopes = BTreeSet::from([target]);
                    scopes.extend(view.scope_descendants(target).iter().copied());
                    // History can restore any retained action. Reset and startup can activate dormant work.
                    for scope in scopes {
                        for (r, row) in view.reactions().iter() {
                            if row.scope() == scope {
                                graph.add_edge(key, r, ());
                            }
                        }
                        for (action, row) in view.actions().iter() {
                            if row.scope() == scope {
                                for trigger in view.action_triggers(action) {
                                    graph.add_edge(key, trigger.reaction(), ());
                                }
                            }
                        }
                    }
                }
            }

            let sets = close_affected_sets(&graph, seeds.as_view());
            let mut result = Self {
                routes: OwnedLocalRoutes::default(),
                reactions: policies.values().copied().collect(),
                action_dependants: Vec::new(),
                reaction_dependants: Vec::new(),
                dependants: Vec::new(),
                capacities: LocalCapacityImage {
                    events: enclave.storage_bounds().event_capacity(),
                    admissions: options.admissions,
                    active_invocations,
                    commands_per_invocation: options.commands_per_invocation,
                    deferred_operations: 0,
                    acknowledgments: 0,
                    work_per_turn: options.work_per_turn,
                },
            };

            for (key, action) in view.actions().iter() {
                let mut affected = BTreeSet::from([view.scopes()[action.scope()].reactor()]);
                for trigger in view.action_triggers(key) {
                    affected.extend(&sets[trigger.reaction()]);
                }
                let range = append_set(&mut result.dependants, &affected)?;
                result.action_dependants.push(range);
            }

            for affected in sets.values() {
                let range = append_set(&mut result.dependants, affected)?;
                result.reaction_dependants.push(range);
            }

            // Route observations extend the graph only after local activation projections finish.
            result.routes = OwnedLocalRoutes::derive(&view, graph, sets.as_view())?;
            LocalScheduleView::new(view, result.image())
                .map_err(|_| "invalid local companion")?
                .with_routes(result.route_image())
                .map_err(|_| "invalid route companion")?;
            Ok(result)
        })
    }

    /// Borrow immutable target tables without rebuilding topology.
    pub fn image(&self) -> LocalScheduleImage<'_> {
        LocalScheduleImage {
            reactions: TinyMapRef::from_slice(&self.reactions),
            action_dependants: TinyMapRef::from_slice(&self.action_dependants),
            reaction_dependants: TinyMapRef::from_slice(&self.reaction_dependants),
            dependants: &self.dependants,
            capacities: self.capacities,
        }
    }

    /// Borrows the immutable route projection for target-side validation.
    pub fn route_image(&self) -> LocalRouteScheduleImage<'_> {
        self.routes.image()
    }
}

/// Close reaction consequences to a monotone fixed point without target-time graph discovery.
#[cfg(test)]
fn affected_fixed_point(
    edges: &[BTreeSet<ReactionIndex>],
    owners: &[ReactorIndex],
) -> Vec<BTreeSet<ReactorIndex>> {
    let mut graph = DiGraphMap::new();
    for (source, targets) in TinyMapView::<ReactionIndex, _>::new(edges).iter() {
        graph.add_node(source);
        for target in targets {
            graph.add_edge(source, *target, ());
        }
    }
    close_affected_sets(
        &graph,
        owners
            .iter()
            .map(|owner| BTreeSet::from([*owner]))
            .collect::<TinyMap<ReactionIndex, _>>()
            .as_view(),
    )
    .into_iter()
    .map(|(_, affected)| affected)
    .collect()
}

/// Include modal state changes even when the affected reactor has no callback.
fn modal_owners(
    scopes: TinyMapRef<'_, ScopeIndex, ScopeImage>,
    descendants: &[ScopeIndex],
    target: ScopeIndex,
) -> BTreeSet<ReactorIndex> {
    core::iter::once(target)
        .chain(descendants.iter().copied())
        .map(|scope| scopes[scope].reactor())
        .collect()
}

/// Union callback and modal-state seeds reachable through local activation edges.
fn close_affected_sets(
    graph: &DiGraphMap<ReactionIndex, ()>,
    seeds: TinyMapView<'_, ReactionIndex, BTreeSet<ReactorIndex>>,
) -> TinyMap<ReactionIndex, BTreeSet<ReactorIndex>> {
    let mut traversal = Dfs::empty(graph);
    seeds
        .keys()
        .map(|source| {
            traversal.reset(graph);
            traversal.move_to(source);
            let mut affected = BTreeSet::new();
            while let Some(reaction) = traversal.next(graph) {
                affected.extend(&seeds[reaction]);
            }
            affected
        })
        .collect()
}

/// Append one canonical set with checked packed range arithmetic.
fn append_set<K: tinymap::Key + Ord>(
    flattened: &mut Vec<K>,
    set: &BTreeSet<K>,
) -> Result<SliceRange<K>, &'static str> {
    let start = u32::try_from(flattened.len()).map_err(|_| "projection range overflow")?;
    let len = u32::try_from(set.len()).map_err(|_| "projection range overflow")?;
    start.checked_add(len).ok_or("projection range overflow")?;
    flattened.extend(set);
    Ok(SliceRange::new(start, len))
}

/// Explicit bounded resources for one caller-owned local application.
#[derive(Clone, Debug)]
pub struct PortableOptions {
    /// Stable per-reaction priority and deadline overrides.
    pub reactions: BTreeMap<(ComponentInstanceId, ReactionSlotId), PortableReactionPolicy>,
    /// Explicit permission for execute-late deadline policies.
    pub allow_execute_late: bool,
    /// Reserved and accepted native input slots.
    pub admissions: u32,
    /// Explicit invocation capacity when `infer_parallel_lanes` is false.
    pub active_invocations: u32,
    /// Derive invocation capacity from each Enclave's widest eligible dependency level.
    ///
    /// Counts distinct reactor owners and excludes deadline and external-effect reactions.
    /// Reserves at least one lane for sequential execution.
    pub infer_parallel_lanes: bool,
    /// Each of the separate callback and machine command journals has this capacity.
    pub commands_per_invocation: u32,
    /// Simultaneously owned payload values.
    pub payload_slots: u32,
    /// Maximum accounting units in one machine turn.
    pub work_per_turn: u32,
}

impl Default for PortableOptions {
    /// Supply bounded defaults; event capacity derives from the existing image.
    fn default() -> Self {
        Self {
            reactions: BTreeMap::new(),
            allow_execute_late: false,
            admissions: 8,
            active_invocations: 1,
            infer_parallel_lanes: false,
            commands_per_invocation: 16,
            payload_slots: 32,
            work_per_turn: 32,
        }
    }
}

impl PortableOptions {
    /// Reject empty resources before any target initializer can execute.
    pub fn validate(&self) -> Result<(), &'static str> {
        for (value, name) in [
            (self.admissions, "admissions"),
            (self.commands_per_invocation, "commands_per_invocation"),
            (self.payload_slots, "payload_slots"),
            (self.work_per_turn, "work_per_turn"),
        ] {
            if value == 0 {
                return Err(name);
            }
        }
        if !self.infer_parallel_lanes {
            if self.active_invocations == 0 {
                return Err("active_invocations");
            }
            self.validate_command_capacity(self.active_invocations)?;
        }
        Ok(())
    }

    /// Checks combined machine and invocation journal capacity for the selected lane count.
    fn validate_command_capacity(&self, active_invocations: u32) -> Result<(), &'static str> {
        self.commands_per_invocation
            .checked_mul(active_invocations)
            .and_then(|lanes| lanes.checked_add(self.commands_per_invocation))
            .ok_or("command capacity overflow")?;
        Ok(())
    }
}
