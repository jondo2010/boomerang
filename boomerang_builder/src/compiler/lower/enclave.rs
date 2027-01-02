//! Enclave-local stable selection and runtime image materialization.

use super::*;
use crate::compiler;

#[derive(Clone)]
/// Stable semantic owner of one execution scope before dense keys are allocated.
enum ScopeOwner {
    /// The root scope owned by a reactor.
    Reactor(compiler::ReactorId),
    /// A nested scope owned by a reactor mode.
    Mode(compiler::ModeId),
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
/// Stable semantic owner of one required runtime binding.
enum BindingOwner {
    /// State initializer for the identified reactor.
    State(compiler::ReactorId),
    /// Callback implementation for the identified reaction.
    Reaction(compiler::ReactionId),
    /// Payload implementation for the identified representative port.
    Port(compiler::PortId),
    /// Payload implementation for the identified standard action.
    Action(compiler::ActionId),
}

/// Identify the enclave, table and key for a missing runtime row.
fn missing_image_row(
    enclave: &compiler::StableEnclaveId,
    table: &'static str,
    key: impl std::fmt::Debug,
) -> CompileError {
    CompileError::InvalidDeployment {
        message: format!("Enclave {enclave} {table} table has no row for {key:?}"),
    }
}

/// Converts a packed-slice capacity error into an Enclave-scoped compile error.
fn packed_overflow(
    enclave: &compiler::StableEnclaveId,
) -> impl FnOnce(PackedSliceOverflow) -> CompileError + '_ {
    |error| CompileError::ResourceOverflow {
        enclave: enclave.clone(),
        resource: error.table(),
    }
}

/// Canonically ordered stable semantic records selected for one Enclave.
struct CanonicalEnclaveSelection<'a> {
    /// Reactors assigned to the Enclave.
    reactors: Vec<(&'a compiler::ReactorId, &'a compiler::Reactor)>,
    /// Actions owned by the selected reactors.
    actions: Vec<(&'a compiler::ActionId, &'a compiler::Action)>,
    /// Modes grouped by their canonical reactor order.
    modes: Vec<(&'a compiler::ModeId, &'a compiler::Mode)>,
    /// Canonical representatives of local port equivalence classes.
    representatives: Vec<compiler::PortId>,
    /// Reactions owned by the selected reactors.
    reactions: Vec<(&'a compiler::ReactionId, &'a compiler::Reaction)>,
}

impl<'a> CanonicalEnclaveSelection<'a> {
    /// Selects and canonically orders the stable semantic records owned by `enclave_id`.
    fn select(
        topology: &'a compiler::ApplicationTopology,
        enclave_id: &compiler::StableEnclaveId,
        analysis: &GlobalAnalysis,
    ) -> Self {
        let mut reactors = topology
            .reactors()
            .filter(|(id, _)| {
                topology
                    .membership(id)
                    .is_some_and(|p| p.enclave() == enclave_id)
            })
            .collect::<Vec<_>>();
        sort_by_encoded_identity(&mut reactors);
        let reactor_ids = reactors
            .iter()
            .map(|(id, _)| (*id).clone())
            .collect::<BTreeSet<_>>();
        let mut actions = topology
            .actions()
            .filter(|(_, action)| reactor_ids.contains(action.reactor()))
            .collect::<Vec<_>>();
        sort_by_encoded_identity(&mut actions);
        let modes = ordered_modes(topology, &reactors);
        let mut local_ports = topology
            .ports()
            .filter(|(_, port)| reactor_ids.contains(port.reactor()))
            .collect::<Vec<_>>();
        sort_by_encoded_identity(&mut local_ports);
        let port_representatives = local_ports
            .iter()
            .map(|(id, _)| ((*id).clone(), analysis.port_representatives[*id].clone()))
            .collect::<BTreeMap<_, _>>();
        let mut representatives = port_representatives.values().cloned().collect::<Vec<_>>();
        representatives.sort_by_cached_key(canonical_identity_text);
        representatives.dedup();
        let mut reactions = topology
            .reactions()
            .filter(|(_, reaction)| reactor_ids.contains(reaction.reactor()))
            .collect::<Vec<_>>();
        sort_by_encoded_identity(&mut reactions);
        Self {
            reactors,
            actions,
            modes,
            representatives,
            reactions,
        }
    }
}

/// Dense action rows and their owner-issued keys.
struct LoweredActions {
    /// Dense action rows allocated by the image table builder.
    images: tinymap::HeapTinyMapBuilder<ActionIndex, ActionImage>,
    /// Actual image-owned action keys for stable topology identities.
    indices: BTreeMap<compiler::ActionId, ActionIndex>,
}

/// Direct payload binding requirements and their image-owned keys.
struct LoweredBindings {
    /// Stable host-side requirements in binding-key order.
    entries: Box<[RequiredBinding]>,
    /// Dense binding key allocated for each stable semantic owner.
    indices: BTreeMap<BindingOwner, BindingSlotIndex>,
    /// Runtime image rows keyed by their owner-generated binding identities.
    images: tinymap::HeapTinyMapBuilder<BindingSlotIndex, OwnedBindingImage>,
}

/// Lowers boundary routes incident on the Enclave's locally materialized ports.
fn lower_routes(
    topology: &compiler::ApplicationTopology,
    enclave_id: &compiler::StableEnclaveId,
    port_indices: &BTreeMap<compiler::PortId, PortIndex>,
) -> Result<
    tinymap::HeapSealedTinyMap<boomerang_runtime_types::image::RouteIndex, OwnedRouteImage>,
    CompileError,
> {
    let mut routes = Vec::new();
    for (boundary, connection) in topology.connections() {
        let source_reactor = topology
            .port(connection.source())
            .expect("validated connection source exists")
            .reactor();
        let target_reactor = topology
            .port(connection.target())
            .expect("validated connection target exists")
            .reactor();
        let source_enclave = topology
            .membership(source_reactor)
            .expect("validated source reactor exists")
            .enclave();
        let target_enclave = topology
            .membership(target_reactor)
            .expect("validated target reactor exists")
            .enclave();
        let (timing_domain, delay_nanos, scheduled) = match connection.semantics() {
            compiler::ConnectionSemantics::Logical { after } => (
                TimingDomain::Logical,
                duration_nanos(after, enclave_id)?,
                after.is_some_and(|delay| delay > time::Duration::ZERO)
                    || source_enclave != target_enclave,
            ),
            compiler::ConnectionSemantics::Physical { after } => (
                TimingDomain::Physical,
                duration_nanos(after, enclave_id)?,
                true,
            ),
        };
        if !scheduled {
            continue;
        }
        if let Some(&local_port) = port_indices.get(connection.source()) {
            routes.push((
                boundary.clone(),
                local_port,
                RouteDirection::Outbound,
                timing_domain,
                delay_nanos,
            ));
        }
        if let Some(&local_port) = port_indices.get(connection.target()) {
            routes.push((
                boundary.clone(),
                local_port,
                RouteDirection::Inbound,
                timing_domain,
                delay_nanos,
            ));
        }
    }
    routes.sort_by_cached_key(|route| {
        (
            canonical_identity_text(&route.0),
            route_direction_rank(route.2),
        )
    });
    let mut images = tinymap::HeapTinyMapBuilder::heap();
    for (boundary, local_port, direction, timing_domain, delay_nanos) in routes {
        images
            .try_insert(OwnedRouteImage::new(
                boundary,
                local_port,
                direction,
                timing_domain,
                delay_nanos,
            ))
            .map_err(|_| CompileError::ResourceOverflow {
                enclave: enclave_id.clone(),
                resource: "routes",
            })?;
    }
    Ok(images.seal())
}

/// Dense entity tables plus temporary stable-to-dense resolution state.
struct LoweredEntityTables {
    /// Runtime reactor rows in canonical stable-identity order.
    reactors: tinymap::HeapTinyMapBuilder<ReactorIndex, ReactorImage>,
    /// Runtime action rows in canonical stable-identity order.
    actions: tinymap::HeapTinyMapBuilder<ActionIndex, ActionImage>,
    /// Runtime representative-port rows in canonical stable-identity order.
    ports: tinymap::HeapTinyMapBuilder<PortIndex, PortImage>,
    /// Runtime reaction rows in canonical stable-identity order.
    reactions: tinymap::HeapTinyMapBuilder<ReactionIndex, ReactionImage>,
    /// Runtime mode rows grouped by their owning reactor.
    modes: tinymap::HeapTinyMapBuilder<ModeIndex, ModeImage>,
    /// Runtime scope rows in owner-generated dense-key order.
    scopes: tinymap::HeapTinyMapBuilder<ScopeIndex, ScopeImage>,
    /// Packed action and port trigger relationships.
    reaction_triggers: Box<[LevelReactionImage]>,
    /// Packed ordered reaction input-port relationships.
    reaction_use_ports: Box<[PortIndex]>,
    /// Packed ordered reaction output-port relationships.
    reaction_effect_ports: Box<[PortIndex]>,
    /// Packed ordered reaction action-effect relationships.
    reaction_actions: Box<[ActionIndex]>,
    /// Packed reaction enabled-mode filters.
    reaction_modes: Box<[ModeIndex]>,
}

/// Narrow resolution state required to build scope and lifecycle relationships.
struct RelationshipInputs {
    /// Dense reactor key for each stable reactor identity.
    reactor_indices: BTreeMap<compiler::ReactorId, ReactorIndex>,
    /// Dense action key for each stable action identity.
    action_indices: BTreeMap<compiler::ActionId, ActionIndex>,
    /// Dense mode key for each stable mode identity.
    mode_indices: BTreeMap<compiler::ModeId, ModeIndex>,
    /// Dense execution scope allocated for each stable mode identity.
    mode_scopes: BTreeMap<compiler::ModeId, ScopeIndex>,
    /// Dense reaction key for each stable reaction identity.
    reaction_indices: BTreeMap<compiler::ReactionId, ReactionIndex>,
    /// Parent relation for every final owner-generated execution scope.
    scope_parents: BTreeMap<ScopeIndex, Option<ScopeIndex>>,
    /// Stable semantic owner recorded for every final owner-generated scope key.
    scope_owners: BTreeMap<ScopeIndex, ScopeOwner>,
    /// Execution scope containing each final owner-generated action key.
    action_scopes: BTreeMap<ActionIndex, ScopeIndex>,
    /// Execution scope containing each final owner-generated reaction key.
    reaction_scopes: BTreeMap<ReactionIndex, ScopeIndex>,
}

/// Allocates dense entity keys and resolves stable intra-Enclave references.
fn lower_entity_tables(
    deployment: &DeploymentResolution<'_>,
    enclave_id: &compiler::StableEnclaveId,
    analysis: &GlobalAnalysis,
    selection: &CanonicalEnclaveSelection<'_>,
    bindings: &LoweredBindings,
    action_rows: LoweredActions,
) -> Result<
    (
        LoweredEntityTables,
        RelationshipInputs,
        BTreeMap<compiler::PortId, PortIndex>,
    ),
    CompileError,
> {
    let topology = deployment.topology();
    let CanonicalEnclaveSelection {
        reactors,
        actions,
        modes,
        representatives,
        reactions,
    } = selection;
    let binding_indices = &bindings.indices;
    let empty_span = tinymap::IndexSpan::new(0, 0);
    let mut reactor_images = tinymap::HeapTinyMapBuilder::<ReactorIndex, _>::heap();
    let mut reactor_indices = BTreeMap::new();
    for (id, _) in reactors {
        let key = reactor_images
            .try_insert(ReactorImage::new(
                BindingSlotIndex::new(0),
                StateSlotIndex::new(0),
                ScopeIndex::new(0),
                empty_span,
                None,
                None,
            ))
            .map_err(|_| CompileError::ResourceOverflow {
                enclave: enclave_id.clone(),
                resource: "reactors",
            })?;
        reactor_indices.insert((*id).clone(), key);
    }
    let LoweredActions {
        images: mut action_images,
        indices: action_indices,
    } = action_rows;
    let mut scope_images = tinymap::HeapTinyMapBuilder::<ScopeIndex, ScopeImage>::heap();
    let mut root_scopes = BTreeMap::new();
    let mut mode_scopes = BTreeMap::new();
    let mut scope_owners_by_key = BTreeMap::new();
    let scope_owners = reactors
        .iter()
        .map(|(id, _)| ScopeOwner::Reactor((*id).clone()))
        .chain(modes.iter().map(|(id, _)| ScopeOwner::Mode((*id).clone())));
    for owner in scope_owners {
        let scope = scope_images
            .try_insert(ScopeImage::new(
                None,
                ReactorIndex::new(0),
                None,
                tinymap::SliceRange::new(0, 0),
                tinymap::SliceRange::new(0, 0),
                tinymap::SliceRange::new(0, 0),
                tinymap::SliceRange::new(0, 0),
                tinymap::SliceRange::new(0, 0),
                tinymap::SliceRange::new(0, 0),
            ))
            .map_err(|_| CompileError::ResourceOverflow {
                enclave: enclave_id.clone(),
                resource: "scopes",
            })?;
        scope_owners_by_key.insert(scope, owner.clone());
        match owner {
            ScopeOwner::Reactor(id) => root_scopes.insert(id, scope),
            ScopeOwner::Mode(id) => mode_scopes.insert(id, scope),
        };
    }
    let mut mode_images = tinymap::HeapTinyMapBuilder::<ModeIndex, ModeImage>::heap();
    let mut mode_indices = BTreeMap::new();
    let mut reactor_mode_spans = BTreeMap::new();
    for (reactor_id, _) in reactors {
        let reactor_modes = modes
            .iter()
            .filter(|(_, mode)| mode.reactor() == *reactor_id)
            .copied()
            .collect::<Vec<_>>();
        let start = mode_images.len();
        let count = reactor_modes.len();
        for (id, _) in reactor_modes {
            let key = mode_images
                .try_insert(ModeImage::new(reactor_indices[reactor_id], mode_scopes[id]))
                .map_err(|_| CompileError::ResourceOverflow {
                    enclave: enclave_id.clone(),
                    resource: "modes",
                })?;
            mode_indices.insert(id.clone(), key);
        }
        let span = tinymap::IndexSpan::new(start, count);
        reactor_mode_spans.insert((*reactor_id).clone(), span);
    }
    let mut port_images = tinymap::HeapTinyMapBuilder::<PortIndex, PortImage>::heap();
    let mut representative_indices = BTreeMap::new();
    for id in representatives {
        let key = port_images
            .try_insert(PortImage::new(
                ScopeIndex::new(0),
                tinymap::SliceRange::new(0, 0),
                BindingSlotIndex::new(0),
            ))
            .map_err(|_| CompileError::ResourceOverflow {
                enclave: enclave_id.clone(),
                resource: "ports",
            })?;
        representative_indices.insert(id.clone(), key);
    }
    let port_indices = topology
        .ports()
        .filter(|(_, port)| reactor_indices.contains_key(port.reactor()))
        .map(|(id, _)| {
            (
                id.clone(),
                representative_indices[&analysis.port_representatives[id]],
            )
        })
        .collect::<BTreeMap<_, _>>();
    let mut reaction_images = tinymap::HeapTinyMapBuilder::<ReactionIndex, ReactionImage>::heap();
    let mut reaction_indices = BTreeMap::new();
    for (id, _) in reactions {
        let key = reaction_images
            .try_insert(ReactionImage::new(
                ReactorIndex::new(0),
                ScopeIndex::new(0),
                0,
                BindingSlotIndex::new(0),
                tinymap::SliceRange::new(0, 0),
                tinymap::SliceRange::new(0, 0),
                tinymap::SliceRange::new(0, 0),
                tinymap::SliceRange::new(0, 0),
            ))
            .map_err(|_| CompileError::ResourceOverflow {
                enclave: enclave_id.clone(),
                resource: "reactions",
            })?;
        reaction_indices.insert((*id).clone(), key);
    }
    let scope_for = |reactor: &compiler::ReactorId, mode: Option<&compiler::ModeId>| {
        mode.map_or(root_scopes[reactor], |mode| mode_scopes[mode])
    };
    let mut state_slots = tinymap::HeapTinyMapBuilder::<StateSlotIndex, ()>::heap();
    let mut state_slot_indices = BTreeMap::new();
    for (id, _) in reactors {
        let key = state_slots
            .try_insert(())
            .map_err(|_| CompileError::ResourceOverflow {
                enclave: enclave_id.clone(),
                resource: "state-slots",
            })?;
        state_slot_indices.insert((*id).clone(), key);
    }
    for (id, reactor) in reactors {
        *reactor_images
            .get_mut(reactor_indices[*id])
            .ok_or_else(|| missing_image_row(enclave_id, "reactors", reactor_indices[*id]))? =
            ReactorImage::new(
                binding_indices[&BindingOwner::State((*id).clone())],
                state_slot_indices[*id],
                root_scopes[*id],
                reactor_mode_spans[*id],
                modes
                    .iter()
                    .filter(|(_, mode)| mode.reactor() == *id)
                    .find(|(_, mode)| mode.parent().is_none() && mode.is_initial())
                    .map(|(id, _)| mode_indices[*id]),
                reactor.bank().map(|bank| {
                    boomerang_runtime_types::image::BankInfoImage::new(bank.index(), bank.total())
                }),
            );
    }
    let mut flattened_triggers = PackedSliceBuilder::new("reaction-triggers");
    let mut action_triggers = action_indices
        .values()
        .copied()
        .map(|key| (key, Vec::new()))
        .collect::<BTreeMap<_, Vec<LevelReactionImage>>>();
    for (id, reaction) in reactions {
        for relation in reaction.relations() {
            if !relation.flags().is_trigger() {
                continue;
            }
            if let compiler::ReactionRelationTarget::Action(action) = relation.target() {
                let action_key = action_indices
                    .get(action)
                    .copied()
                    .ok_or_else(|| missing_image_row(enclave_id, "action indices", action))?;
                action_triggers
                    .get_mut(&action_key)
                    .ok_or_else(|| missing_image_row(enclave_id, "action triggers", action_key))?
                    .push(LevelReactionImage::new(
                        analysis.reaction_levels[*id],
                        reaction_indices[*id],
                    ));
            }
        }
    }
    for triggers in action_triggers.values_mut() {
        triggers.sort_unstable();
        triggers.dedup();
    }
    let mut action_slots = tinymap::HeapTinyMapBuilder::<ActionSlotIndex, ()>::heap();
    let mut action_slot_indices = BTreeMap::new();
    for (id, _) in actions {
        let key = action_slots
            .try_insert(())
            .map_err(|_| CompileError::ResourceOverflow {
                enclave: enclave_id.clone(),
                resource: "action-slots",
            })?;
        action_slot_indices.insert((*id).clone(), key);
    }
    for (id, action) in actions {
        let triggers = &action_triggers[&action_indices[*id]];
        let triggers = flattened_triggers
            .try_extend_exact(triggers.iter().copied())
            .map_err(packed_overflow(enclave_id))?;
        let timing = match action.kind() {
            compiler::ActionKind::Logical { minimum_delay } => ActionTiming::Standard {
                domain: TimingDomain::Logical,
                min_delay_nanos: duration_nanos(minimum_delay, enclave_id)?,
            },
            compiler::ActionKind::Physical { minimum_delay } => ActionTiming::Standard {
                domain: TimingDomain::Physical,
                min_delay_nanos: duration_nanos(minimum_delay, enclave_id)?,
            },
            compiler::ActionKind::Timer { period, .. } => ActionTiming::Timer {
                period_nanos: period
                    .map(|period| duration_nanos(Some(period), enclave_id))
                    .transpose()?,
            },
            compiler::ActionKind::Startup => ActionTiming::Timer { period_nanos: None },
            compiler::ActionKind::Shutdown => ActionTiming::Shutdown,
        };
        *action_images
            .get_mut(action_indices[*id])
            .ok_or_else(|| missing_image_row(enclave_id, "actions", action_indices[*id]))? =
            ActionImage::new(
                scope_for(action.reactor(), action.mode()),
                action_slot_indices[*id],
                timing,
                triggers,
                matches!(
                    action.kind(),
                    compiler::ActionKind::Logical { .. } | compiler::ActionKind::Physical { .. }
                )
                .then(|| binding_indices[&BindingOwner::Action((*id).clone())]),
            );
    }
    let mut port_triggers = representative_indices
        .values()
        .copied()
        .map(|key| (key, Vec::new()))
        .collect::<BTreeMap<_, Vec<LevelReactionImage>>>();
    for (id, reaction) in reactions {
        for relation in reaction.relations() {
            if relation.flags().is_trigger() {
                if let compiler::ReactionRelationTarget::Port(port) = relation.target() {
                    let port_key = port_indices
                        .get(port)
                        .copied()
                        .ok_or_else(|| missing_image_row(enclave_id, "port indices", port))?;
                    port_triggers
                        .get_mut(&port_key)
                        .ok_or_else(|| missing_image_row(enclave_id, "port triggers", port_key))?
                        .push(LevelReactionImage::new(
                            analysis.reaction_levels[*id],
                            reaction_indices[*id],
                        ));
                }
            }
        }
    }
    for triggers in port_triggers.values_mut() {
        triggers.sort_unstable();
        triggers.dedup();
    }
    for id in representatives {
        let triggers = &port_triggers[&representative_indices[id]];
        let port = topology.port(id).expect("port representative exists");
        let triggers = flattened_triggers
            .try_extend_exact(triggers.iter().copied())
            .map_err(packed_overflow(enclave_id))?;
        *port_images
            .get_mut(representative_indices[id])
            .ok_or_else(|| missing_image_row(enclave_id, "ports", representative_indices[id]))? =
            PortImage::new(
                scope_for(port.reactor(), port.mode()),
                triggers,
                binding_indices[&BindingOwner::Port(id.clone())],
            );
    }
    let mut use_ports = PackedSliceBuilder::new("reaction-use-ports");
    let mut effect_ports = PackedSliceBuilder::new("reaction-effect-ports");
    let mut reaction_actions = PackedSliceBuilder::new("reaction-actions");
    let mut reaction_modes = PackedSliceBuilder::new("reaction-modes");
    for (id, reaction) in reactions {
        let mut use_values = Vec::new();
        let mut effect_values = Vec::new();
        let mut action_values = Vec::new();
        for relation in reaction.relations() {
            match relation.target() {
                compiler::ReactionRelationTarget::Port(port) => {
                    if relation.flags().is_use() && !use_values.contains(&port_indices[port]) {
                        use_values.push(port_indices[port]);
                    }
                    if relation.flags().is_effect() && !effect_values.contains(&port_indices[port])
                    {
                        effect_values.push(port_indices[port]);
                    }
                }
                compiler::ReactionRelationTarget::Action(action) => {
                    if relation.flags().is_use() || relation.flags().is_effect() {
                        action_values.push(action_indices[action]);
                    }
                }
            }
        }
        let use_range = use_ports
            .try_extend_exact(use_values)
            .map_err(packed_overflow(enclave_id))?;
        let effect_range = effect_ports
            .try_extend_exact(effect_values)
            .map_err(packed_overflow(enclave_id))?;
        let action_range = reaction_actions
            .try_extend_exact(action_values)
            .map_err(packed_overflow(enclave_id))?;
        let mode_range = reaction_modes
            .try_extend_exact(
                reaction
                    .options()
                    .enabled_modes()
                    .iter()
                    .map(|mode| mode_indices[mode]),
            )
            .map_err(packed_overflow(enclave_id))?;
        let component = topology
            .reactor(reaction.reactor())
            .expect("validated reaction owner")
            .component();
        let slots = DescriptorSlots::for_component(deployment, component)?;
        let slot = slots.reaction_slot(id)?;
        let external_effect = slots
            .descriptor
            .reaction_slots()
            .iter()
            .find(|entry| entry.id == slot)
            .expect("resolved descriptor reaction")
            .external_effect;
        let image = ReactionImage::new(
            reactor_indices[reaction.reactor()],
            scope_for(reaction.reactor(), reaction.options().mode()),
            analysis.reaction_levels[*id],
            binding_indices[&BindingOwner::Reaction((*id).clone())],
            use_range,
            effect_range,
            action_range,
            mode_range,
        )
        .with_effect_contract(external_effect);
        *reaction_images
            .get_mut(reaction_indices[*id])
            .ok_or_else(|| missing_image_row(enclave_id, "reactions", reaction_indices[*id]))? =
            if let Some(transition) = reaction.options().transition() {
                image.with_mode_effect(boomerang_runtime_types::image::ModeEffectImage {
                    target: mode_indices[transition.target()],
                    transition: match transition.kind() {
                        compiler::ModeTransitionKind::Reset => {
                            boomerang_runtime_types::image::TransitionKind::Reset
                        }
                        compiler::ModeTransitionKind::History => {
                            boomerang_runtime_types::image::TransitionKind::History
                        }
                    },
                })
            } else {
                image
            };
    }
    let mut scope_parents = BTreeMap::new();
    for (id, reactor) in reactors {
        scope_parents.insert(
            root_scopes[*id],
            reactor.parent().and_then(|parent| {
                root_scopes
                    .get(parent)
                    .map(|root| reactor.scope_mode().map_or(*root, |mode| mode_scopes[mode]))
            }),
        );
    }
    for (id, mode) in modes {
        scope_parents.insert(
            mode_scopes[*id],
            Some(
                mode.parent()
                    .map_or(root_scopes[mode.reactor()], |parent| mode_scopes[parent]),
            ),
        );
    }
    let action_scopes = actions
        .iter()
        .map(|(id, action)| {
            (
                action_indices[*id],
                scope_for(action.reactor(), action.mode()),
            )
        })
        .collect::<BTreeMap<_, _>>();
    let reaction_scopes = reactions
        .iter()
        .map(|(id, reaction)| {
            (
                reaction_indices[*id],
                scope_for(reaction.reactor(), reaction.options().mode()),
            )
        })
        .collect::<BTreeMap<_, _>>();
    Ok((
        LoweredEntityTables {
            reactors: reactor_images,
            actions: action_images,
            ports: port_images,
            reactions: reaction_images,
            modes: mode_images,
            scopes: scope_images,
            reaction_triggers: flattened_triggers.into_boxed_slice(),
            reaction_use_ports: use_ports.into_boxed_slice(),
            reaction_effect_ports: effect_ports.into_boxed_slice(),
            reaction_actions: reaction_actions.into_boxed_slice(),
            reaction_modes: reaction_modes.into_boxed_slice(),
        },
        RelationshipInputs {
            reactor_indices,
            action_indices,
            mode_indices,
            mode_scopes,
            reaction_indices,
            scope_parents,
            scope_owners: scope_owners_by_key,
            action_scopes,
            reaction_scopes,
        },
        port_indices,
    ))
}

/// Scope and lifecycle tables derived after all entity keys are known.
struct LoweredRelationshipTables {
    /// Packed transitive descendants owned by individual scopes.
    scope_descendants: Box<[ScopeIndex]>,
    /// Packed logical actions owned by individual scopes.
    scope_logical_actions: Box<[ActionIndex]>,
    /// Packed timer startup records owned by individual scopes.
    scope_timer_startups: Box<[TimerStartupImage]>,
    /// Packed reset reactions owned by individual scopes.
    scope_reset_reactions: Box<[LevelReactionImage]>,
    /// Packed startup reactions owned by individual scopes.
    scope_startup_reactions: Box<[LifecycleReactionImage]>,
    /// Packed shutdown reactions owned by individual scopes.
    scope_shutdown_reactions: Box<[LifecycleReactionImage]>,
    /// Enclave-wide one-shot startup actions.
    startup_actions: Box<[TimerStartupImage]>,
    /// Enclave-wide periodic timer startup actions.
    timer_startup_actions: Box<[TimerStartupImage]>,
    /// Enclave-wide shutdown reactions.
    shutdown_reactions: Box<[LifecycleReactionImage]>,
    /// Enclave-wide actions populated during shutdown.
    shutdown_actions: Box<[ActionIndex]>,
}

/// Builds packed scope and lifecycle relationships from resolved entity keys.
fn lower_relationship_tables(
    topology: &ApplicationTopology,
    enclave_id: &compiler::StableEnclaveId,
    analysis: &GlobalAnalysis,
    selection: &CanonicalEnclaveSelection<'_>,
    scopes: &mut tinymap::HeapTinyMapBuilder<ScopeIndex, ScopeImage>,
    inputs: &RelationshipInputs,
) -> Result<LoweredRelationshipTables, CompileError> {
    let CanonicalEnclaveSelection {
        reactors: _,
        actions,
        modes: _,
        representatives: _,
        reactions,
    } = selection;
    let reactor_indices = &inputs.reactor_indices;
    let action_indices = &inputs.action_indices;
    let mode_indices = &inputs.mode_indices;
    let reaction_indices = &inputs.reaction_indices;
    let mode_scopes = &inputs.mode_scopes;
    let scope_parents = &inputs.scope_parents;
    let scope_owners = &inputs.scope_owners;
    let action_scopes = &inputs.action_scopes;
    let reaction_scopes = &inputs.reaction_scopes;
    let level_reaction = |reaction: &compiler::ReactionId| {
        LevelReactionImage::new(
            analysis.reaction_levels[reaction],
            reaction_indices[reaction],
        )
    };
    let mut startup_actions = Vec::new();
    let mut timer_startup_actions = Vec::new();
    for (id, action) in actions {
        match action.kind() {
            compiler::ActionKind::Startup => {
                startup_actions.push(TimerStartupImage::new(action_indices[*id], 0));
            }
            compiler::ActionKind::Timer { offset, .. } => {
                timer_startup_actions.push(TimerStartupImage::new(
                    action_indices[*id],
                    duration_nanos(offset, enclave_id)?,
                ));
            }
            _ => {}
        }
    }
    let mut reset_by_scope = scope_owners
        .keys()
        .copied()
        .map(|scope| (scope, Vec::new()))
        .collect::<BTreeMap<_, Vec<LevelReactionImage>>>();
    let mut startup_by_scope = scope_owners
        .keys()
        .copied()
        .map(|scope| (scope, Vec::new()))
        .collect::<BTreeMap<_, Vec<LifecycleReactionImage>>>();
    let mut shutdown_by_scope = scope_owners
        .keys()
        .copied()
        .map(|scope| (scope, Vec::new()))
        .collect::<BTreeMap<_, Vec<LifecycleReactionImage>>>();
    for (id, reaction) in reactions {
        let scope = reaction_scopes[&reaction_indices[*id]];
        for mode in reaction.options().reset_modes() {
            let mode_scope = mode_scopes
                .get(mode)
                .copied()
                .ok_or_else(|| missing_image_row(enclave_id, "mode scopes", mode))?;
            reset_by_scope
                .get_mut(&mode_scope)
                .ok_or_else(|| missing_image_row(enclave_id, "scope reset reactions", mode_scope))?
                .push(level_reaction(id));
        }
        for relation in reaction.relations() {
            if !relation.flags().is_trigger() {
                continue;
            }
            let compiler::ReactionRelationTarget::Action(action_id) = relation.target() else {
                continue;
            };
            let entry = LifecycleReactionImage::new(level_reaction(id), action_indices[action_id]);
            match topology
                .action(action_id)
                .expect("reaction action exists")
                .kind()
            {
                compiler::ActionKind::Startup => {
                    // A child reactor has no transition of its own. Its nearest
                    // enclosing mode drives first entry, even through nested children.
                    let mut owner = scope;
                    while matches!(scope_owners[&owner], ScopeOwner::Reactor(_)) {
                        let Some(parent) = scope_parents[&owner] else {
                            // Unscoped children start through ordinary startup actions.
                            owner = scope;
                            break;
                        };
                        owner = parent;
                    }
                    startup_by_scope
                        .get_mut(&owner)
                        .ok_or_else(|| {
                            missing_image_row(enclave_id, "scope startup reactions", owner)
                        })?
                        .push(entry);
                }
                compiler::ActionKind::Shutdown => shutdown_by_scope
                    .get_mut(&scope)
                    .ok_or_else(|| {
                        missing_image_row(enclave_id, "scope shutdown reactions", scope)
                    })?
                    .push(entry),
                _ => {}
            }
        }
    }
    for values in reset_by_scope.values_mut() {
        values.sort_unstable();
        values.dedup();
    }
    for values in startup_by_scope
        .values_mut()
        .chain(shutdown_by_scope.values_mut())
    {
        values.sort_by_key(|entry| entry.reaction());
        values.dedup_by_key(|entry| entry.reaction());
    }
    let is_descendant = |mut candidate: ScopeIndex, ancestor: ScopeIndex| loop {
        if candidate == ancestor {
            break true;
        }
        let Some(parent) = scope_parents[&candidate] else {
            break false;
        };
        candidate = parent;
    };
    let mut scope_descendants = PackedSliceBuilder::new("scope-descendants");
    let mut scope_logical_actions = PackedSliceBuilder::new("scope-logical-actions");
    let mut scope_timer_startups = PackedSliceBuilder::new("scope-timer-startups");
    let mut scope_reset_reactions = PackedSliceBuilder::new("scope-reset-reactions");
    let mut scope_startup_reactions = PackedSliceBuilder::new("scope-startup-reactions");
    let mut scope_shutdown_reactions = PackedSliceBuilder::new("scope-shutdown-reactions");
    for (&scope, &parent) in scope_parents {
        let descendants = scope_descendants
            .try_extend(
                scope_parents
                    .keys()
                    .copied()
                    .filter(|candidate| is_descendant(*candidate, scope)),
            )
            .map_err(packed_overflow(enclave_id))?;
        let logical_actions = scope_logical_actions
            .try_extend(
                actions
                    .iter()
                    .filter(|(id, action)| {
                        let action_scope = action_scopes[&action_indices[*id]];
                        !matches!(action.kind(), compiler::ActionKind::Physical { .. })
                            && is_descendant(action_scope, scope)
                    })
                    .map(|(id, _)| action_indices[*id]),
            )
            .map_err(packed_overflow(enclave_id))?;
        let timer_startups = scope_timer_startups
            .try_extend(
                timer_startup_actions
                    .iter()
                    .copied()
                    .filter(|entry| is_descendant(action_scopes[&entry.action()], scope)),
            )
            .map_err(packed_overflow(enclave_id))?;
        let reset_reactions = scope_reset_reactions
            .try_extend({
                let mut values = reset_by_scope
                    .iter()
                    .filter(|(candidate, _)| is_descendant(**candidate, scope))
                    .flat_map(|(_, values)| values.iter().copied())
                    .collect::<Vec<_>>();
                values.sort_unstable();
                values.dedup();
                values
            })
            .map_err(packed_overflow(enclave_id))?;
        let startup_reactions = scope_startup_reactions
            .try_extend_exact(startup_by_scope[&scope].iter().copied())
            .map_err(packed_overflow(enclave_id))?;
        let shutdown_reactions = scope_shutdown_reactions
            .try_extend_exact(shutdown_by_scope[&scope].iter().copied())
            .map_err(packed_overflow(enclave_id))?;
        let (reactor, mode) = match &scope_owners[&scope] {
            ScopeOwner::Reactor(reactor) => (reactor_indices[reactor], None),
            ScopeOwner::Mode(mode_id) => {
                let mode = topology.mode(mode_id).expect("selected mode exists");
                (reactor_indices[mode.reactor()], Some(mode_indices[mode_id]))
            }
        };
        *scopes
            .get_mut(scope)
            .ok_or_else(|| missing_image_row(enclave_id, "scopes", scope))? = ScopeImage::new(
            parent,
            reactor,
            mode,
            descendants,
            logical_actions,
            timer_startups,
            reset_reactions,
            startup_reactions,
            shutdown_reactions,
        );
    }
    let mut shutdown_reactions = shutdown_by_scope
        .values()
        .flat_map(|values| values.iter().copied())
        .collect::<Vec<_>>();
    shutdown_reactions.sort_by_key(|entry| entry.reaction());
    shutdown_reactions.dedup_by_key(|entry| entry.reaction());
    let mut shutdown_actions = shutdown_reactions
        .iter()
        .map(|entry| entry.action())
        .collect::<Vec<_>>();
    shutdown_actions.sort_unstable();
    shutdown_actions.dedup();
    Ok(LoweredRelationshipTables {
        scope_descendants: scope_descendants.into_boxed_slice(),
        scope_logical_actions: scope_logical_actions.into_boxed_slice(),
        scope_timer_startups: scope_timer_startups.into_boxed_slice(),
        scope_reset_reactions: scope_reset_reactions.into_boxed_slice(),
        scope_startup_reactions: scope_startup_reactions.into_boxed_slice(),
        scope_shutdown_reactions: scope_shutdown_reactions.into_boxed_slice(),
        startup_actions: startup_actions.into_boxed_slice(),
        timer_startup_actions: timer_startup_actions.into_boxed_slice(),
        shutdown_reactions: shutdown_reactions.into_boxed_slice(),
        shutdown_actions: shutdown_actions.into_boxed_slice(),
    })
}

/// Assembles and validates the final owned runtime image from lowered table groups.
fn assemble_enclave_image(
    enclave_id: &compiler::StableEnclaveId,
    bindings: LoweredBindings,
    entities: LoweredEntityTables,
    relationships: LoweredRelationshipTables,
    routes: tinymap::HeapSealedTinyMap<boomerang_runtime_types::image::RouteIndex, OwnedRouteImage>,
    storage_bounds: StorageBounds,
    callbacks: (Vec<u32>, Vec<Vec<compiler::CallbackArgument>>),
) -> Result<OwnedEnclaveImage, CompileError> {
    let LoweredBindings {
        entries: binding_entries,
        indices: _,
        images: binding_images,
    } = bindings;
    let LoweredEntityTables {
        reactors,
        actions,
        ports,
        reactions,
        modes,
        scopes,
        reaction_triggers,
        reaction_use_ports,
        reaction_effect_ports,
        reaction_actions,
        reaction_modes,
    } = entities;
    let LoweredRelationshipTables {
        scope_descendants,
        scope_logical_actions,
        scope_timer_startups,
        scope_reset_reactions,
        scope_startup_reactions,
        scope_shutdown_reactions,
        startup_actions,
        timer_startup_actions,
        shutdown_reactions,
        shutdown_actions,
    } = relationships;
    let owned = OwnedEnclaveImage {
        declarations: Default::default(),
        method_positions: callbacks.0,
        layouts: Vec::new(),
        callback_arguments: callbacks.1,
        id: enclave_id.clone(),
        reactors: reactors.seal(),
        actions: actions.seal(),
        ports: ports.seal(),
        reactions: reactions.seal(),
        modes: modes.seal(),
        scopes: scopes.seal(),
        reaction_triggers,
        reaction_use_ports,
        reaction_effect_ports,
        reaction_actions,
        reaction_modes,
        scope_descendants,
        scope_logical_actions,
        scope_timer_startups,
        scope_reset_reactions,
        scope_startup_reactions,
        scope_shutdown_reactions,
        startup_actions,
        timer_startup_actions,
        shutdown_reactions,
        shutdown_actions,
        routes,
        binding_images: binding_images.seal(),
        required_bindings: RequiredBindings {
            entries: binding_entries,
        },
        storage_bounds,
    };
    owned
        .with_view(|_| ())
        .map_err(|error| CompileError::InvalidImage {
            enclave: enclave_id.clone(),
            message: error.to_string(),
        })?;
    Ok(owned)
}

/// Lowers one canonically ordered Enclave slice using deployment-wide analysis.
pub(super) fn lower_enclave(
    deployment: &DeploymentResolution<'_>,
    enclave_id: &compiler::StableEnclaveId,
    analysis: &GlobalAnalysis,
    descriptor_slots: &BTreeMap<ComponentInstanceId, DescriptorSlots<'_>>,
    captured: Option<&mut super::LocalObservations>,
) -> Result<OwnedEnclaveImage, CompileError> {
    let topology = deployment.topology();
    let selection = CanonicalEnclaveSelection::select(topology, enclave_id, analysis);
    let actions = &selection.actions;
    let mut action_images = tinymap::HeapTinyMapBuilder::<ActionIndex, _>::heap();
    let mut action_indices = BTreeMap::new();
    for (id, _) in actions {
        let key = action_images
            .try_insert(ActionImage::new(
                ScopeIndex::new(0),
                ActionSlotIndex::new(0),
                ActionTiming::Shutdown,
                tinymap::SliceRange::new(0, 0),
                None,
            ))
            .map_err(|_| CompileError::ResourceOverflow {
                enclave: enclave_id.clone(),
                resource: "actions",
            })?;
        action_indices.insert((*id).clone(), key);
    }
    let action_rows = LoweredActions {
        images: action_images,
        indices: action_indices,
    };
    let bindings = lower_bindings(
        topology,
        enclave_id,
        &selection,
        descriptor_slots,
        &action_rows.indices,
    )?;
    let (mut entities, relationship_inputs, port_indices) = lower_entity_tables(
        deployment,
        enclave_id,
        analysis,
        &selection,
        &bindings,
        action_rows,
    )?;
    let callbacks = lower_callbacks(
        topology,
        &selection,
        descriptor_slots,
        &relationship_inputs,
        &port_indices,
    );
    let relationships = lower_relationship_tables(
        topology,
        enclave_id,
        analysis,
        &selection,
        &mut entities.scopes,
        &relationship_inputs,
    )?;
    let route_images = lower_routes(topology, enclave_id, &port_indices)?;

    let storage_bounds = storage_bounds(
        deployment,
        enclave_id,
        &selection.reactors,
        selection.actions.len(),
    )?;
    let mut image = assemble_enclave_image(
        enclave_id,
        bindings,
        entities,
        relationships,
        route_images,
        storage_bounds,
        callbacks,
    )?;
    for (_, reactor) in &selection.reactors {
        let id = reactor.component();
        let selected = deployment
            .binding(id)
            .and_then(|binding| binding.configured.as_ref().map(|(decl, _)| decl))
            .or(descriptor_slots[id].descriptor.declaration.as_ref());
        if let Some(decl) = selected {
            image.declarations.insert(
                id.clone(),
                (decl.clone(), descriptor_slots[id].descriptor.bounds()),
            );
        }
    }
    image.resolve_layouts()?;
    if let Some(mapping) = captured {
        mapping.ports = port_indices;
        mapping.bind_modes(&image, selection.modes.iter().map(|(id, _)| *id))?;
    }
    Ok(image)
}

/// Resolve the portable callback ABI while descriptor and stable-to-dense maps remain available.
/// Legacy-only lexical references remain explicit for replacement generation to reject.
fn lower_callbacks(
    topology: &ApplicationTopology,
    selection: &CanonicalEnclaveSelection<'_>,
    descriptors: &BTreeMap<ComponentInstanceId, DescriptorSlots<'_>>,
    inputs: &RelationshipInputs,
    ports: &BTreeMap<compiler::PortId, PortIndex>,
) -> (Vec<u32>, Vec<Vec<compiler::CallbackArgument>>) {
    use crate::descriptor::{
        DescriptorLifecycle as L, DescriptorRelationshipKind as K,
        DescriptorRelationshipTarget as T,
    };
    use compiler::CallbackArgument as A;
    selection
        .reactions
        .iter()
        .map(|(id, reaction)| {
            let component = topology
                .reactor(reaction.reactor())
                .expect("checked owner")
                .component();
            let slots = &descriptors[component];
            // A declared reaction already supplies its argument order. Trigger-only
            // dependencies do not add parameters to the method signature.
            if let Some(declaration) = &slots.descriptor.declaration {
                let method = &declaration.reactions[reaction.declaration_position() as usize];
                let arguments = method
                    .arguments
                    .iter()
                    .filter_map(|arg| {
                        let path = declaration
                            .field_path(reaction.reactor().path(), arg.name()?)
                            .expect("validated field");
                        if matches!(arg, compiler::ReactionArgument::Schedule(_)) || (matches!(arg,compiler::ReactionArgument::Read(_)|compiler::ReactionArgument::OptionalRead(_)) && declaration.fields.iter().any(|f|matches!(f,compiler::ReactorField::Logical(name,..) | compiler::ReactorField::Physical(name,..) if Some(name.as_str())==arg.name()))) {
                            return Some(A::Action(
                                inputs.action_indices[&compiler::ActionId::from_path(path)],
                            ));
                        }
                        if matches!(arg, compiler::ReactionArgument::Presence(_)) {
                            return Some(A::Presence(
                                inputs.action_indices[&compiler::ActionId::from_path(path)],
                            ));
                        }
                        let key = ports[&compiler::PortId::from_path(path)];
                        match arg {
                            compiler::ReactionArgument::Read(_)
                            | compiler::ReactionArgument::OptionalRead(_) => Some(A::Input(key)),
                            compiler::ReactionArgument::Write(_) => Some(A::Output(key)),
                            _ => None,
                        }
                    })
                    .collect();
                return (reaction.declaration_position(), arguments);
            }
            let slot = slots.reaction_slot(id).expect("checked reaction slot");
            let mut relations = slots
                .descriptor
                .relationships()
                .iter()
                .filter(|r| r.reaction == slot && r.kind != K::Scope)
                .collect::<Vec<_>>();
            relations.sort_by_key(|r| {
                (
                    match r.kind {
                        K::Trigger => 0,
                        K::Use => 1,
                        _ => 2,
                    },
                    r.declaration_position,
                )
            });
            let mut seen = Vec::new();
            let mut arguments = Vec::new();
            for r in relations {
                if seen.contains(&r.target) {
                    continue;
                }
                seen.push(r.target.clone());
                let argument = match &r.target {
                    T::Port(slot) => ports
                        .iter()
                        .find(|(id, _)| slots.matches_relative_path(id.path(), slot.path()))
                        .map(|(id, key)| {
                            if topology.port(id).expect("checked port").direction()
                                == compiler::PortDirection::Input
                            {
                                A::Input(*key)
                            } else {
                                A::Output(*key)
                            }
                        }),
                    T::Action(slot) => selection
                        .actions
                        .iter()
                        .find(|(id, _)| slots.matches_relative_path(id.path(), slot.path()))
                        .map(|(id, action)| {
                            if matches!(action.kind(), compiler::ActionKind::Timer { .. }) {
                                A::Presence(inputs.action_indices[*id])
                            } else {
                                A::Action(inputs.action_indices[*id])
                            }
                        }),
                    T::Lifecycle(L::Reset) => continue,
                    T::Lifecycle(lifecycle) => selection
                        .actions
                        .iter()
                        .find(|(_, action)| {
                            action.reactor() == reaction.reactor()
                                && matches!(
                                    (lifecycle, action.kind()),
                                    (L::Startup, compiler::ActionKind::Startup)
                                        | (L::Shutdown, compiler::ActionKind::Shutdown)
                                )
                        })
                        .map(|(id, _)| A::Presence(inputs.action_indices[*id])),
                    T::Mode(slot) => selection
                        .modes
                        .iter()
                        .find(|(id, _)| slots.matches_relative_path(id.path(), slot.path()))
                        .map(|(id, _)| {
                            A::Mode(boomerang_runtime_types::image::ModeEffectImage {
                                target: inputs.mode_indices[*id],
                                transition: match r.mode_transition {
                                    Some(compiler::ModeTransitionKind::History) => {
                                        boomerang_runtime_types::image::TransitionKind::History
                                    }
                                    _ => boomerang_runtime_types::image::TransitionKind::Reset,
                                },
                            })
                        }),
                    T::Lexical(_) => None,
                };
                arguments.push(argument.unwrap_or(A::Unsupported));
            }
            (reaction.declaration_position(), arguments)
        })
        .unzip()
}

/// Allocates the Enclave binding table from stable semantic owners.
fn lower_bindings(
    topology: &ApplicationTopology,
    enclave_id: &compiler::StableEnclaveId,
    selection: &CanonicalEnclaveSelection<'_>,
    descriptor_slots: &BTreeMap<ComponentInstanceId, DescriptorSlots<'_>>,
    action_indices: &BTreeMap<compiler::ActionId, ActionIndex>,
) -> Result<LoweredBindings, CompileError> {
    let mut named = Vec::new();
    let mut initializer_actions = BTreeMap::new();
    for (id, action) in &selection.actions {
        if !matches!(
            action.kind(),
            compiler::ActionKind::Logical { .. } | compiler::ActionKind::Physical { .. }
        ) {
            continue;
        }
        let component = topology
            .reactor(action.reactor())
            .expect("validated action owner")
            .component();
        let slots = &descriptor_slots[component];
        let action_slot = slots.action_slot(id)?;
        initializer_actions.insert(
            (component.clone(), action_slot.clone()),
            action_indices[*id],
        );
        named.push((
            BindingOwner::Action((*id).clone()),
            format!("action/{id}"),
            RequiredBinding::Action {
                component: component.clone(),
                implementation: slots.implementation.clone(),
                action: action_slot,
            },
        ));
    }
    for (id, reactor) in &selection.reactors {
        let component = reactor.component();
        let slots = &descriptor_slots[component];
        let declaration = slots.reactor_slot(id)?;
        let initializer = declaration
            .capabilities
            .as_ref()
            .map(|required| -> Result<_, CompileError> {
                let actions = required
                    .actions
                    .iter()
                    .map(|action| {
                        let index = initializer_actions
                            .get(&(component.clone(), action.clone()))
                            .copied()
                            .ok_or_else(|| CompileError::MissingInitializerAction {
                                component: component.clone(),
                                implementation: slots.implementation.clone(),
                                reactor: declaration.id.clone(),
                                action: action.clone(),
                            })?;
                        Ok(ResolvedInitializerAction {
                            slot: action.clone(),
                            index,
                        })
                    })
                    .collect::<Result<Vec<_>, CompileError>>()?;
                Ok(ResolvedInitializerCapabilities {
                    source: required.source.clone(),
                    actions,
                    clock_control: required.clock_control,
                    output_observer: required.output_observer,
                })
            })
            .transpose()?;
        named.push((
            BindingOwner::State((*id).clone()),
            format!("state/{id}"),
            RequiredBinding::State {
                component: component.clone(),
                implementation: slots.implementation.clone(),
                reactor: declaration.id.clone(),
                initializer,
            },
        ));
    }
    for (id, reaction) in &selection.reactions {
        let component = topology
            .reactor(reaction.reactor())
            .expect("validated reaction owner")
            .component();
        let slots = &descriptor_slots[component];
        named.push((
            BindingOwner::Reaction((*id).clone()),
            format!("reaction/{id}"),
            RequiredBinding::Reaction {
                component: component.clone(),
                implementation: slots.implementation.clone(),
                reaction: slots.reaction_slot(id)?,
            },
        ));
    }
    for id in &selection.representatives {
        let port = topology.port(id).expect("selected port representative");
        let component = topology
            .reactor(port.reactor())
            .expect("validated port owner")
            .component();
        let slots = &descriptor_slots[component];
        named.push((
            BindingOwner::Port(id.clone()),
            format!("port/{id}"),
            RequiredBinding::Port {
                component: component.clone(),
                implementation: slots.implementation.clone(),
                port: slots.port_slot(id, port.bank())?,
            },
        ));
    }
    named.sort_by(|left, right| left.1.cmp(&right.1));
    let mut entries = Vec::with_capacity(named.len());
    let mut indices = BTreeMap::new();
    let mut images = tinymap::HeapTinyMapBuilder::<BindingSlotIndex, _>::heap();
    for (owner, id, binding) in named {
        let key = images
            .try_insert(OwnedBindingImage::new(id, binding.kind()))
            .map_err(|_| CompileError::ResourceOverflow {
                enclave: enclave_id.clone(),
                resource: "bindings",
            })?;
        indices.insert(owner, key);
        entries.push(binding);
    }
    Ok(LoweredBindings {
        entries: entries.into_boxed_slice(),
        indices,
        images,
    })
}

/// Use the lowering order when resolving optional mode observers.
pub(super) fn ordered_modes<'a>(
    topology: &'a compiler::ApplicationTopology,
    reactors: &[(&'a compiler::ReactorId, &'a compiler::Reactor)],
) -> Vec<(&'a compiler::ModeId, &'a compiler::Mode)> {
    reactors
        .iter()
        .flat_map(|(reactor_id, _)| {
            let mut values = topology
                .modes()
                .filter(move |(_, mode)| mode.reactor() == *reactor_id)
                .collect::<Vec<_>>();
            sort_by_encoded_identity(&mut values);
            values
        })
        .collect::<Vec<_>>()
}
