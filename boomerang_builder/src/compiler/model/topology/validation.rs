//! Check structural ownership and deployment consistency.

use super::*;

/// Look up a reference or report its owner and missing target.
pub(super) fn require<'a, I, T>(
    map: &'a BTreeMap<I, T>,
    id: &I,
    owner: &impl fmt::Display,
    kind: &'static str,
) -> Result<&'a T, TopologyBuildError>
where
    I: Ord + fmt::Display,
{
    map.get(id)
        .ok_or_else(|| TopologyBuildError::MissingReference {
            owner: owner.to_string(),
            kind,
            id: id.to_string(),
        })
}

/// Return the path suffix below the declared owner.
fn relative_segments<'a>(
    child: &'a StablePath,
    owner: &StablePath,
) -> Option<&'a [StablePathSegment]> {
    child.segments().strip_prefix(owner.segments())
}

/// Reject typed indices in paths that permit only names.
fn validate_name_only_path(
    id: &(impl std::ops::Deref<Target = StablePath> + fmt::Display),
    kind: &'static str,
) -> Result<(), TopologyBuildError> {
    if id
        .segments()
        .iter()
        .all(|segment| matches!(segment, StablePathSegment::Name(_)))
    {
        Ok(())
    } else {
        Err(invalid_ownership(
            id,
            format!("{kind} path must contain only named segments"),
        ))
    }
}

/// Require one named segment below the owner.
fn validate_name_child(
    child: &(impl std::ops::Deref<Target = StablePath> + fmt::Display),
    owner: &StablePath,
    kind: &'static str,
) -> Result<(), TopologyBuildError> {
    let path: &StablePath = child;
    if matches!(
        relative_segments(path, owner),
        Some([StablePathSegment::Name(_)])
    ) {
        Ok(())
    } else {
        Err(invalid_ownership(
            child,
            format!("{kind} path must be one named child of declared owner '{owner}'"),
        ))
    }
}

/// Collected structural members belonging to one bank declaration.
struct BankFamily {
    /// Total declared by every member of the family.
    total: u32,
    /// Bank indices present in the topology.
    indices: BTreeSet<u32>,
}

/// Match the path suffix to the declared bank membership.
fn validate_bank_child(
    child: &(impl std::ops::Deref<Target = StablePath> + fmt::Display),
    owner: &StablePath,
    bank: Option<BankMember>,
    kind: &'static str,
) -> Result<Option<(StablePath, BankMember)>, TopologyBuildError> {
    let path: &StablePath = child;
    match (relative_segments(path, owner), bank) {
        (Some([StablePathSegment::Name(_)]), None) => Ok(None),
        (
            Some([StablePathSegment::Name(_), StablePathSegment::BankIndex(path_index)]),
            Some(member),
        ) if *path_index == member.index() => Ok(Some((
            path.parent().expect("bank member has a named base"),
            member,
        ))),
        (Some([StablePathSegment::Name(_)]), Some(_)) => Err(invalid_ownership(
            child,
            format!("{kind} bank metadata requires a typed bank suffix"),
        )),
        (
            Some([StablePathSegment::Name(_), StablePathSegment::BankIndex(_)]),
            None,
        ) => Err(invalid_ownership(
            child,
            format!("{kind} typed bank suffix requires bank metadata"),
        )),
        (
            Some([StablePathSegment::Name(_), StablePathSegment::BankIndex(path_index)]),
            Some(member),
        ) => Err(invalid_ownership(
            child,
            format!(
                "{kind} bank suffix index {path_index} does not match metadata index {}",
                member.index()
            ),
        )),
        _ => Err(invalid_ownership(
            child,
            format!(
                "{kind} path must be owner/name or banked owner/name/#bN for declared owner '{owner}'"
            ),
        )),
    }
}

/// Record a member index and check the common bank width.
fn record_bank_member(
    families: &mut BTreeMap<StablePath, BankFamily>,
    base: StablePath,
    member: BankMember,
) -> Result<(), TopologyBuildError> {
    let family = families.entry(base.clone()).or_insert_with(|| BankFamily {
        total: member.total(),
        indices: BTreeSet::new(),
    });
    if family.total != member.total() {
        return Err(invalid_ownership(
            &base,
            format!(
                "bank family has inconsistent totals {} and {}",
                family.total,
                member.total()
            ),
        ));
    }
    family.indices.insert(member.index());
    Ok(())
}

/// Reject incomplete banks and names shared with scalar declarations.
fn validate_bank_families(
    families: BTreeMap<StablePath, BankFamily>,
    ordinary_bases: &BTreeSet<StablePath>,
) -> Result<(), TopologyBuildError> {
    for (base, family) in families {
        if ordinary_bases.contains(&base) {
            return Err(invalid_ownership(
                &base,
                "declaration base cannot be both ordinary and banked",
            ));
        }
        if family.indices.iter().copied().ne(0..family.total) {
            return Err(invalid_ownership(
                &base,
                format!(
                    "bank family must contain every index from 0 through {}",
                    family.total - 1
                ),
            ));
        }
    }
    Ok(())
}

/// Require distinct consecutive positions from zero for each owner.
fn validate_declaration_positions(
    positions: BTreeMap<ReactorId, Vec<u32>>,
    kind: &'static str,
) -> Result<(), TopologyBuildError> {
    for (reactor, mut positions) in positions {
        positions.sort_unstable();
        let len = u32::try_from(positions.len()).unwrap_or(u32::MAX);
        if positions.into_iter().ne(0..len) {
            return Err(invalid_ownership(
                &reactor,
                format!(
                    "{kind} declaration positions must be unique contiguous ordinals starting at zero"
                ),
            ));
        }
    }
    Ok(())
}

/// Identify the declaration that violates an ownership rule.
fn invalid_ownership(entity: &impl fmt::Display, reason: impl Into<String>) -> TopologyBuildError {
    TopologyBuildError::InvalidOwnership {
        entity: entity.to_string(),
        reason: reason.into(),
    }
}

/// Identify the declaration that violates a mode rule.
fn invalid_modal(entity: &impl fmt::Display, reason: impl Into<String>) -> TopologyBuildError {
    TopologyBuildError::InvalidModalStructure {
        entity: entity.to_string(),
        reason: reason.into(),
    }
}

/// Check references and structural constraints across topology tables.
pub(super) fn validate_topology(
    builder: &ApplicationTopologyBuilder,
    ports: &BTreeMap<PortId, Port>,
) -> Result<(), TopologyBuildError> {
    validate_components(&builder.components, &builder.reactors)?;
    validate_modes(&builder.modes, &builder.reactors)?;
    validate_placement_groups(&builder.placement_groups)?;
    validate_reactors(&builder.reactors, &builder.components, &builder.modes)?;
    validate_actions(&builder.actions, &builder.reactors, &builder.modes)?;
    validate_ports(ports, &builder.reactors, &builder.modes)?;
    validate_connections(&builder.connections, ports, &builder.reactors)?;

    validate_reactions(
        &builder.reactions,
        &builder.reactors,
        &builder.actions,
        ports,
        &builder.modes,
    )?;
    validate_layout(
        &builder.reactors,
        &builder.membership,
        &builder.enclaves,
        &builder.placement_groups,
        &builder.reactions,
        &builder.actions,
        ports,
    )
}

/// Check component paths with an exception for declared child reactors.
fn validate_components(
    components: &BTreeMap<ComponentInstanceId, ComponentInstance>,
    reactors: &BTreeMap<ReactorId, Reactor>,
) -> Result<(), TopologyBuildError> {
    for component in components.values() {
        // Child reactor instances share their validated structural reactor path.
        if component.declaration.is_some()
            && reactors
                .get(&ReactorId::from_path(component.id.path().clone()))
                .is_some_and(|r| r.parent.is_some() && r.component == component.id)
        {
            continue;
        }
        validate_name_only_path(&component.id, "component")?;
    }
    Ok(())
}

/// Check mode ownership, parent cycles and initial sibling selection.
fn validate_modes(
    modes: &BTreeMap<ModeId, Mode>,
    reactors: &BTreeMap<ReactorId, Reactor>,
) -> Result<(), TopologyBuildError> {
    for mode in modes.values() {
        require(reactors, &mode.reactor, &mode.id, "reactor")?;
        let expected_parent = mode
            .parent
            .as_ref()
            .map(|id| id.path())
            .unwrap_or(mode.reactor.path());
        if !matches!(
            relative_segments(mode.id.path(), expected_parent),
            Some([StablePathSegment::Name(_)])
        ) {
            return Err(invalid_modal(
                &mode.id,
                format!("mode path must be one named child of declared owner '{expected_parent}'"),
            ));
        }
        if let Some(parent) = &mode.parent {
            let parent_mode = require(modes, parent, &mode.id, "mode")?;
            if parent_mode.reactor != mode.reactor {
                return Err(invalid_modal(
                    &mode.id,
                    "parent mode belongs to another reactor",
                ));
            }
        }
    }

    let mut initial = BTreeSet::new();
    for mode in modes.values() {
        if let Some(parent) = &mode.parent {
            let mut cursor = Some(parent);
            let mut seen = BTreeSet::new();
            while let Some(id) = cursor {
                if id == &mode.id || !seen.insert(id) {
                    return Err(invalid_modal(&mode.id, "mode hierarchy contains a cycle"));
                }
                cursor = require(modes, id, &mode.id, "mode")?.parent.as_ref();
            }
        }
        if mode.initial && !initial.insert((mode.reactor.clone(), mode.parent.clone())) {
            return Err(invalid_modal(&mode.id, "multiple initial sibling modes"));
        }
    }
    Ok(())
}

// A child component owns its own descriptor. The parent only projects its public ports.
/// Check child placement and interface compatibility against reactor declarations.
fn validate_declared_children(
    reactor: &Reactor,
    component: &ComponentInstance,
    reactors: &BTreeMap<ReactorId, Reactor>,
    components: &BTreeMap<ComponentInstanceId, ComponentInstance>,
) -> Result<(), TopologyBuildError> {
    if let Some(declaration) = &component.declaration {
        use crate::compiler::ReactorField as Field;
        for field in &declaration.fields {
            let (Field::Child(name) | Field::ScopedChild(name, _)) = field else {
                continue;
            };
            let id = declaration
                .field_path(reactor.id.path(), name)
                .map(ReactorId::from_path)
                .map_err(|e| invalid_ownership(&reactor.id, e.to_string()))?;
            let child = require(reactors, &id, &reactor.id, "child")?;
            let selected = require(components, &child.component, &id, "component")?
                .declaration
                .as_ref()
                .ok_or_else(|| invalid_ownership(&id, "expected child reactor"))?;
            if child.parent.as_ref() != Some(&reactor.id)
                || child.component.path() != child.id.path()
            {
                return Err(invalid_ownership(
                    &id,
                    "invalid child reactor placement or parent",
                ));
            }
            let projected = declaration
                .fields
                .iter()
                .filter_map(|f| {
                    let (path, input, schema) = match f {
                        Field::ChildInput(n, s) => (n, true, s),
                        Field::ChildOutput(n, s) => (n, false, s),
                        _ => return None,
                    };
                    let port = path.strip_prefix(name.as_str())?.strip_prefix('.')?;
                    Some((port, input, schema))
                })
                .collect::<BTreeSet<_>>();
            let actual = selected
                .fields
                .iter()
                .filter_map(|f| match f {
                    Field::Input(n, s) => Some((n.as_str(), true, s)),
                    Field::Output(n, s) => Some((n.as_str(), false, s)),
                    _ => None,
                })
                .collect::<BTreeSet<_>>();
            if projected != actual {
                return Err(invalid_ownership(&id, "incompatible child interface"));
            }
        }
    }
    Ok(())
}

/// Check reactor ownership, bank membership, payload schemas and mode scope.
fn validate_reactors(
    reactors: &BTreeMap<ReactorId, Reactor>,
    components: &BTreeMap<ComponentInstanceId, ComponentInstance>,
    modes: &BTreeMap<ModeId, Mode>,
) -> Result<(), TopologyBuildError> {
    let mut keys = BTreeMap::new();
    let mut types = BTreeMap::new();
    let mut bank_families = BTreeMap::new();
    let mut ordinary_bases = BTreeSet::new();
    for reactor in reactors.values() {
        let component = require(components, &reactor.component, &reactor.id, "component")?;
        validate_declared_children(reactor, component, reactors, components)?;
        if let Some(declaration) = &component.declaration {
            for schema in declaration.fields.iter().filter_map(|field| field.schema()) {
                if schema.key.is_empty()
                    || keys
                        .insert(schema.key, schema.local)
                        .is_some_and(|old| old != schema.local)
                    || types
                        .insert(schema.local, schema.key)
                        .is_some_and(|old| old != schema.key)
                {
                    return Err(invalid_ownership(
                        &reactor.id,
                        format!("inconsistent payload schema {}", schema.key),
                    ));
                }
            }
        }
        let bank = if let Some(parent) = reactor.parent.as_ref() {
            validate_bank_child(&reactor.id, parent.path(), reactor.bank, "reactor")?
        } else {
            // Component ownership is the typed reference above; a top-level reactor path is an
            // independent name-only ancestry, optionally ending in one typed bank index.
            match (reactor.id.segments(), reactor.bank) {
                (segments, None)
                    if !segments.is_empty()
                        && segments
                            .iter()
                            .all(|segment| matches!(segment, StablePathSegment::Name(_))) =>
                {
                    None
                }
                (segments, Some(member))
                    if segments.len() > 1
                        && matches!(segments.last(), Some(StablePathSegment::BankIndex(index)) if *index == member.index())
                        && segments[..segments.len() - 1]
                            .iter()
                            .all(|segment| matches!(segment, StablePathSegment::Name(_))) =>
                {
                    Some((
                        reactor
                            .id
                            .parent()
                            .expect("bank member has a named base")
                            .path()
                            .clone(),
                        member,
                    ))
                }
                _ => {
                    return Err(invalid_ownership(
                        &reactor.id,
                        "top-level reactor path must be name-only or end in a matching bank index",
                    ));
                }
            }
        };
        match bank {
            Some((base, member)) => record_bank_member(&mut bank_families, base, member)?,
            None => {
                ordinary_bases.insert(reactor.id.path().clone());
            }
        }
        if let Some(parent_id) = &reactor.parent {
            let parent = require(reactors, parent_id, &reactor.id, "reactor")?;
            let owner = require(components, &parent.component, &parent.id, "component")?;
            let declared = owner.declaration.as_ref().is_some_and(|declaration| {
                declaration.fields.iter().any(|field| {
                    let (crate::compiler::ReactorField::Child(name)
                    | crate::compiler::ReactorField::ScopedChild(name, _)) = field
                    else {
                        return false;
                    };
                    declaration
                        .field_path(parent.id.path(), name)
                        .map(ReactorId::from_path)
                        .is_ok_and(|id| id == reactor.id)
                })
            });
            if reactor.component != parent.component && !declared {
                return Err(invalid_ownership(
                    &reactor.id,
                    "child reactor belongs to a different component than its parent",
                ));
            }
        }
        if let Some(scope_mode) = &reactor.scope_mode {
            let parent = reactor.parent.as_ref().ok_or_else(|| {
                invalid_modal(
                    &reactor.id,
                    "reactor scope mode requires a structural parent",
                )
            })?;
            let mode = require(modes, scope_mode, &reactor.id, "mode")?;
            if &mode.reactor != parent {
                return Err(invalid_modal(
                    &reactor.id,
                    "reactor scope mode is not owned by its structural parent",
                ));
            }
        }
    }
    validate_bank_families(bank_families, &ordinary_bases)?;

    Ok(())
}

/// Check group paths and reject cycles in the placement hierarchy.
fn validate_placement_groups(
    groups: &BTreeMap<PlacementGroupId, PlacementGroup>,
) -> Result<(), TopologyBuildError> {
    for group in groups.values() {
        validate_name_only_path(&group.id, "placement group")?;
        if let Some(parent) = &group.parent {
            validate_name_child(&group.id, parent.path(), "placement group")?;
            require(groups, parent, &group.id, "placement group")?;
        }
    }

    for group in groups.values() {
        let mut cursor = group.parent.as_ref();
        let mut seen = BTreeSet::new();
        while let Some(id) = cursor {
            if id == &group.id || !seen.insert(id) {
                return Err(invalid_ownership(
                    &group.id,
                    "placement-group hierarchy contains a cycle",
                ));
            }
            cursor = require(groups, id, &group.id, "placement group")?
                .parent
                .as_ref();
        }
    }
    Ok(())
}

/// Require the referenced mode to belong to the same reactor.
fn validate_mode_owner(
    mode: Option<&ModeId>,
    reactor: &ReactorId,
    modes: &BTreeMap<ModeId, Mode>,
    owner: &impl fmt::Display,
) -> Result<(), TopologyBuildError> {
    if let Some(mode_id) = mode {
        let mode = require(modes, mode_id, owner, "mode")?;
        if &mode.reactor != reactor {
            return Err(invalid_modal(owner, "mode belongs to another reactor"));
        }
    }
    Ok(())
}

/// Check action ownership, scope and declaration order.
fn validate_actions(
    actions: &BTreeMap<ActionId, Action>,
    reactors: &BTreeMap<ReactorId, Reactor>,
    modes: &BTreeMap<ModeId, Mode>,
) -> Result<(), TopologyBuildError> {
    let mut positions = BTreeMap::<ReactorId, Vec<u32>>::new();
    for action in actions.values() {
        validate_name_child(&action.id, action.reactor.path(), "action")?;
        require(reactors, &action.reactor, &action.id, "reactor")?;
        validate_mode_owner(action.mode.as_ref(), &action.reactor, modes, &action.id)?;
        positions
            .entry(action.reactor.clone())
            .or_default()
            .push(action.declaration_position);
    }
    validate_declaration_positions(positions, "action")
}

/// Check port ownership, bank completeness and declaration order.
fn validate_ports(
    ports: &BTreeMap<PortId, Port>,
    reactors: &BTreeMap<ReactorId, Reactor>,
    modes: &BTreeMap<ModeId, Mode>,
) -> Result<(), TopologyBuildError> {
    let mut bank_families = BTreeMap::new();
    let mut ordinary_bases = BTreeSet::new();
    let mut positions = BTreeMap::<ReactorId, Vec<u32>>::new();
    for port in ports.values() {
        match validate_bank_child(&port.id, port.reactor.path(), port.bank, "port")? {
            Some((base, member)) => record_bank_member(&mut bank_families, base, member)?,
            None => {
                ordinary_bases.insert(port.id.path().clone());
            }
        }
        require(reactors, &port.reactor, &port.id, "reactor")?;
        validate_mode_owner(port.mode.as_ref(), &port.reactor, modes, &port.id)?;
        positions
            .entry(port.reactor.clone())
            .or_default()
            .push(port.declaration_position);
    }
    validate_bank_families(bank_families, &ordinary_bases)?;
    validate_declaration_positions(positions, "port")
}

/// Check endpoint directions against the reactor hierarchy.
fn validate_connections(
    connections: &BTreeMap<BoundaryId, Connection>,
    ports: &BTreeMap<PortId, Port>,
    reactors: &BTreeMap<ReactorId, Reactor>,
) -> Result<(), TopologyBuildError> {
    for connection in connections.values() {
        validate_name_only_path(&connection.id, "boundary")?;
        let source = require(ports, &connection.source, &connection.id, "port")?;
        let target = require(ports, &connection.target, &connection.id, "port")?;
        let source_reactor = require(reactors, &source.reactor, &connection.id, "reactor")?;
        let target_reactor = require(reactors, &target.reactor, &connection.id, "reactor")?;
        let (valid, reason) = match (source.direction, target.direction) {
            (PortDirection::Input, PortDirection::Input) => (
                target_reactor.parent.as_ref() == Some(&source.reactor),
                "input-to-input connection must enter a direct child reactor",
            ),
            (PortDirection::Output, PortDirection::Input) => (
                source_reactor.parent == target_reactor.parent,
                "output-to-input connection endpoints must be siblings",
            ),
            (PortDirection::Output, PortDirection::Output) => (
                source_reactor.parent.as_ref() == Some(&target.reactor),
                "output-to-output connection must leave a direct child reactor",
            ),
            (PortDirection::Input, PortDirection::Output) => {
                (false, "input-to-output connection is invalid")
            }
        };
        if !valid {
            return Err(TopologyBuildError::InvalidConnection {
                connection: connection.id.clone(),
                reason,
            });
        }
    }
    Ok(())
}

/// Check enclave roots, membership and reaction access across the deployment.
pub(super) fn validate_layout(
    reactors: &BTreeMap<ReactorId, Reactor>,
    membership: &BTreeMap<ReactorId, ReactorPlacement>,
    enclaves: &BTreeMap<StableEnclaveId, Enclave>,
    placement_groups: &BTreeMap<PlacementGroupId, PlacementGroup>,
    reactions: &BTreeMap<ReactionId, Reaction>,
    actions: &BTreeMap<ActionId, Action>,
    ports: &BTreeMap<PortId, Port>,
) -> Result<(), TopologyBuildError> {
    if membership.is_empty() && enclaves.is_empty() && placement_groups.is_empty() {
        return Ok(());
    }
    for enclave in enclaves.values() {
        let root = require(reactors, &enclave.root, &enclave.id, "reactor")?;
        if require(membership, &root.id, &enclave.id, "deployment membership")?.enclave
            != enclave.id
        {
            return Err(invalid_ownership(
                &enclave.id,
                "declared root belongs to another enclave",
            ));
        }
    }
    for reaction in reactions.values() {
        let owner = &require(
            membership,
            &reaction.reactor,
            &reaction.id,
            "deployment membership",
        )?
        .enclave;
        for relation in &reaction.relations {
            let target = match &relation.target {
                ReactionRelationTarget::Action(id) => &actions[id].reactor,
                ReactionRelationTarget::Port(id) => &ports[id].reactor,
            };
            let other =
                &require(membership, target, &reaction.id, "deployment membership")?.enclave;
            if owner != other {
                return Err(TopologyBuildError::CrossEnclaveReactionRelation {
                    reaction: reaction.id.clone(),
                    reaction_enclave: owner.clone(),
                    target: relation.target.clone(),
                    target_enclave: other.clone(),
                });
            }
        }
    }
    for reactor in reactors.values() {
        let member = require(
            membership,
            &reactor.id,
            &reactor.id,
            "deployment membership",
        )?;
        if let Some(group) = &member.placement_group {
            require(placement_groups, group, &reactor.id, "placement group")?;
        }
        let enclave = require(enclaves, &member.enclave, &reactor.id, "enclave")?;
        let enclave_root = require(reactors, &enclave.root, &reactor.id, "reactor")?;
        let mut cursor = &reactor.id;
        loop {
            if cursor == &enclave.root {
                break;
            }
            let current = require(reactors, cursor, &reactor.id, "reactor")?;
            if require(membership, cursor, &reactor.id, "deployment membership")?.enclave
                != member.enclave
            {
                return Err(invalid_ownership(
                    &reactor.id,
                    "reactor ancestry crosses an enclave boundary",
                ));
            }
            let Some(parent) = current.parent.as_ref() else {
                // One scheduler domain may contain multiple disconnected top-level component
                // trees, but a nested Enclave remains rooted in its structural subtree.
                if enclave_root.parent.is_some() {
                    return Err(invalid_ownership(
                        &reactor.id,
                        "reactor is disconnected from its nested Enclave root",
                    ));
                }
                break;
            };
            cursor = parent;
        }
    }
    Ok(())
}

/// Check reaction paths, target relations and declaration positions.
fn validate_reactions(
    reactions: &BTreeMap<ReactionId, Reaction>,
    reactors: &BTreeMap<ReactorId, Reactor>,
    actions: &BTreeMap<ActionId, Action>,
    ports: &BTreeMap<PortId, Port>,
    modes: &BTreeMap<ModeId, Mode>,
) -> Result<(), TopologyBuildError> {
    let mut generated_families = BTreeMap::<StablePath, BTreeSet<u32>>::new();
    let mut scalar_bases = BTreeSet::new();
    let mut positions = BTreeMap::<ReactorId, Vec<u32>>::new();
    for reaction in reactions.values() {
        positions
            .entry(reaction.reactor.clone())
            .or_default()
            .push(reaction.declaration_position());
        let path = reaction.id.path();
        match relative_segments(path, reaction.reactor.path()) {
            Some([StablePathSegment::Name(_)]) => {
                scalar_bases.insert(path.clone());
            }
            Some([StablePathSegment::GeneratedOrdinal(ordinal)]) => {
                generated_families
                    .entry(reaction.reactor.path().clone())
                    .or_default()
                    .insert(*ordinal);
            }
            Some([StablePathSegment::Name(_), StablePathSegment::GeneratedOrdinal(ordinal)]) => {
                generated_families
                    .entry(path.parent().expect("named generated reaction has a base"))
                    .or_default()
                    .insert(*ordinal);
            }
            _ => {
                return Err(invalid_ownership(
                    &reaction.id,
                    "reaction path must be owner/name, owner/#gN, or owner/name/#gN",
                ));
            }
        }
        require(reactors, &reaction.reactor, &reaction.id, "reactor")?;

        let mut targets = BTreeSet::new();
        let mut relations = reaction.relations.iter().collect::<Vec<_>>();
        relations.sort_by(|left, right| left.target.cmp(&right.target));
        for relation in relations {
            if relation.flags.is_empty() || !targets.insert(relation.target.clone()) {
                return Err(TopologyBuildError::InvalidReactionRelations {
                    reaction: reaction.id.clone(),
                    reason: "empty flags or duplicate target relation",
                });
            }
            let target_reactor = match &relation.target {
                ReactionRelationTarget::Action(id) => {
                    &require(actions, id, &reaction.id, "action")?.reactor
                }
                ReactionRelationTarget::Port(id) => {
                    &require(ports, id, &reaction.id, "port")?.reactor
                }
            };
            require(reactors, target_reactor, &reaction.id, "reactor")?;
        }

        for action_targets in [true, false] {
            let mut positions = reaction
                .relations
                .iter()
                .filter(|relation| {
                    matches!(relation.target, ReactionRelationTarget::Action(_)) == action_targets
                })
                .map(|relation| relation.declaration_position)
                .collect::<Vec<_>>();
            positions.sort_unstable();
            if positions
                .iter()
                .copied()
                .ne(0..u32::try_from(positions.len()).unwrap_or(u32::MAX))
            {
                return Err(TopologyBuildError::InvalidReactionRelations {
                    reaction: reaction.id.clone(),
                    reason:
                        "action and port declaration positions must each be unique and contiguous",
                });
            }
        }

        validate_mode_owner(
            reaction.options.mode.as_ref(),
            &reaction.reactor,
            modes,
            &reaction.id,
        )?;
        for (kind, memberships) in [
            ("enabled", &reaction.options.enabled_modes),
            ("reset", &reaction.options.reset_modes),
        ] {
            let mut seen = BTreeSet::new();
            if memberships.iter().any(|mode| !seen.insert(mode)) {
                return Err(invalid_modal(
                    &reaction.id,
                    format!("duplicate {kind} mode membership"),
                ));
            }
        }
        for mode in reaction
            .options
            .enabled_modes
            .iter()
            .chain(&reaction.options.reset_modes)
        {
            let mode = require(modes, mode, &reaction.id, "mode")?;
            if mode.reactor != reaction.reactor {
                return Err(invalid_modal(
                    &reaction.id,
                    "reaction modal target belongs to another reactor",
                ));
            }
        }
        if let Some(transition) = &reaction.options.transition {
            validate_mode_owner(
                Some(&transition.target),
                &reaction.reactor,
                modes,
                &reaction.id,
            )?;
        }
    }
    for (base, ordinals) in generated_families {
        if scalar_bases.contains(&base) {
            return Err(invalid_ownership(
                &base,
                "identity base cannot be both a scalar and generated reaction family",
            ));
        }
        let len = u32::try_from(ordinals.len()).unwrap_or(u32::MAX);
        if ordinals.iter().copied().ne(0..len) {
            return Err(invalid_ownership(
                &base,
                "generated reaction ordinals must be contiguous starting at zero",
            ));
        }
    }
    validate_declaration_positions(positions, "reaction")
}
