//! Check local schedule tables and resolve each typed key against its own table.

use super::*;

// Defines concrete same-domain adapters from a typed dense key to its matching table. The
// key-to-`usize` representation conversion is deliberately centralized here; every generated
// function's signature prevents a key from indexing an unrelated table domain.
/// Generates constant functions that check typed references against dense tables.
macro_rules! const_dense_ref_adapter {
    ($name:ident, $key:ty, $value:ty, $target:literal) => {
        const fn $name<'a>(
            table: &'static str,
            index: u32,
            field: &'static str,
            key: $key,
            values: TinyMapRef<'a, $key, $value>,
        ) -> Result<&'a $value, ImageValidationError<'a>> {
            let referenced = key.as_u32();
            let dense_index = referenced as usize;
            if dense_index >= values.len() {
                Err(ImageValidationError::ReferenceOutOfBounds {
                    table,
                    index,
                    field,
                    target: $target,
                    referenced,
                })
            } else {
                Ok(&values.as_slice()[dense_index])
            }
        }
    };
}

const_dense_ref_adapter!(check_reactor_ref, ReactorIndex, ReactorImage, "reactors");
const_dense_ref_adapter!(check_action_ref, ActionIndex, ActionImage, "actions");
const_dense_ref_adapter!(check_port_ref, PortIndex, PortImage, "ports");
const_dense_ref_adapter!(
    check_reaction_ref,
    ReactionIndex,
    ReactionImage,
    "reactions"
);
const_dense_ref_adapter!(check_mode_ref, ModeIndex, ModeImage, "modes");
const_dense_ref_adapter!(check_scope_ref, ScopeIndex, ScopeImage, "scopes");
const_dense_ref_adapter!(
    check_binding_ref,
    BindingSlotIndex,
    RequiredBindingImage<'a>,
    "required_bindings"
);

/// Checks that an Enclave table fits the target's dense index range.
const fn check_enclave_len<'a>(
    table: &'static str,
    len: usize,
) -> Result<(), ImageValidationError<'a>> {
    let max_len = if usize::BITS > u32::BITS {
        u32::MAX as usize + 1
    } else {
        usize::MAX
    };
    if len > max_len {
        Err(ImageValidationError::TableTooLarge { table })
    } else {
        Ok(())
    }
}

/// Checks slice bounds and prevents overlap with the previous range.
const fn check_enclave_range<'a, T>(
    table: &'static str,
    index: u32,
    field: &'static str,
    target: &'static str,
    range: SliceRange<T>,
    len: usize,
    previous_end: &mut usize,
) -> Result<(), ImageValidationError<'a>> {
    let end = match range.checked_end() {
        Some(end) if end <= len => end,
        _ => {
            return Err(ImageValidationError::RangeOutOfBounds {
                table,
                index,
                field,
                target,
                start: range.start() as usize,
                len: range.len() as usize,
            });
        }
    };
    if (range.start() as usize) < *previous_end {
        return Err(ImageValidationError::RangesNotMonotonic {
            table,
            index,
            field,
            start: range.start() as usize,
            previous_end: *previous_end,
        });
    }
    *previous_end = end;
    Ok(())
}

/// Checks typed ownership spans for bounds and overlap.
const fn check_enclave_span<'a, K: Key>(
    table: &'static str,
    index: u32,
    field: &'static str,
    target: &'static str,
    span: IndexSpan<K>,
    len: usize,
    previous_end: &mut usize,
) -> Result<(), ImageValidationError<'a>> {
    let end = match span.checked_end() {
        Some(end) if end <= len => end,
        _ => {
            return Err(ImageValidationError::RangeOutOfBounds {
                table,
                index,
                field,
                target,
                start: span.start(),
                len: span.len(),
            });
        }
    };
    if span.start() < *previous_end {
        return Err(ImageValidationError::RangesNotMonotonic {
            table,
            index,
            field,
            start: span.start(),
            previous_end: *previous_end,
        });
    }
    *previous_end = end;
    Ok(())
}

/// Compares UTF-8 byte sequences in lexicographic order during constant evaluation.
const fn compare_utf8(left: &str, right: &str) -> i8 {
    let left = left.as_bytes();
    let right = right.as_bytes();
    let mut index = 0;
    while index < left.len() && index < right.len() {
        if left[index] < right[index] {
            return -1;
        }
        if left[index] > right[index] {
            return 1;
        }
        index += 1;
    }
    if left.len() < right.len() {
        -1
    } else if left.len() > right.len() {
        1
    } else {
        0
    }
}

/// Checks identity syntax and strict order when a previous identity exists.
const fn validate_enclave_id<'a>(
    kind: &'static str,
    index: u32,
    id: &'a str,
    previous: Option<&'a str>,
) -> Result<(), ImageValidationError<'a>> {
    if !valid_id(id) {
        return Err(ImageValidationError::InvalidStableId { kind, index, id });
    }
    if let Some(before) = previous {
        let ordering = compare_utf8(id, before);
        if ordering == 0 {
            return Err(ImageValidationError::DuplicateStableId { kind, index, id });
        }
        if ordering < 0 {
            return Err(ImageValidationError::StableIdsNotSorted { kind, index, id });
        }
    }
    Ok(())
}

/// Validates Federate, target and runtime identities and returns the checked Enclave span end.
pub(super) const fn validate_federate_metadata<'a>(
    federate: &FederateImage<'a>,
    index: u32,
    table: &'static str,
    span_target: &'static str,
) -> Result<usize, ImageValidationError<'a>> {
    const_try!(validate_enclave_id(
        "federate",
        index,
        federate.id().as_str(),
        None,
    ));
    const_try!(validate_enclave_id(
        "target",
        index,
        federate.target().as_str(),
        None,
    ));
    const_try!(validate_enclave_id(
        "runtime",
        index,
        federate.runtime().as_str(),
        None,
    ));

    let span = federate.enclaves();
    let end = match span.checked_end() {
        Some(end) if end <= <EnclaveIndex as Key>::MAX_LEN => end,
        _ => {
            return Err(ImageValidationError::RangeOutOfBounds {
                table,
                index,
                field: "enclaves",
                target: span_target,
                start: span.start(),
                len: span.len(),
            });
        }
    };
    Ok(end)
}

/// Checks Enclave ownership count, image validity, identity order and route pairs.
pub(super) const fn validate_federate_enclaves<'a>(
    federate: &FederateImage<'a>,
    index: u32,
    table: &'static str,
    enclaves: &[EnclaveImage<'a>],
) -> Result<(), ImageValidationError<'a>> {
    let span = federate.enclaves();
    if enclaves.len() != span.len() {
        return Err(ImageValidationError::OwnershipMismatch {
            table,
            index,
            field: "enclaves",
        });
    }

    let mut previous = None;
    let mut offset = 0;
    while offset < span.len() {
        let enclave = &enclaves[offset];
        const_try!(validate_enclave_const(enclave));
        let id = enclave.enclave_id.as_str();
        const_try!(validate_enclave_id(
            "enclave",
            (span.start() + offset) as u32,
            id,
            previous,
        ));
        previous = Some(id);
        offset += 1;
    }
    validate_federate_route_pairs(enclaves)
}

/// Rejects duplicate route halves and inconsistent timing across paired endpoints.
const fn validate_federate_route_pairs<'a>(
    enclaves: &[EnclaveImage<'a>],
) -> Result<(), ImageValidationError<'a>> {
    let mut enclave_offset = 0;
    while enclave_offset < enclaves.len() {
        let routes = enclaves[enclave_offset].routes.as_slice();
        let mut route_offset = 0;
        while route_offset < routes.len() {
            let route = &routes[route_offset];
            let boundary = route.boundary().as_str();
            let mut inbound = None;
            let mut outbound = None;
            let mut inbound_count = 0;
            let mut outbound_count = 0;

            let mut candidate_enclave_offset = 0;
            while candidate_enclave_offset < enclaves.len() {
                let candidates = enclaves[candidate_enclave_offset].routes.as_slice();
                let mut candidate_route_offset = 0;
                while candidate_route_offset < candidates.len() {
                    let candidate = &candidates[candidate_route_offset];
                    if compare_utf8(candidate.boundary().as_str(), boundary) == 0 {
                        match candidate.direction() {
                            RouteDirection::Inbound => {
                                inbound_count += 1;
                                inbound = Some(candidate);
                            }
                            RouteDirection::Outbound => {
                                outbound_count += 1;
                                outbound = Some(candidate);
                            }
                        }
                    }
                    candidate_route_offset += 1;
                }
                candidate_enclave_offset += 1;
            }

            if inbound_count > 1 {
                return Err(ImageValidationError::DuplicateRouteHalf {
                    boundary,
                    direction: RouteDirection::Inbound,
                });
            }
            if outbound_count > 1 {
                return Err(ImageValidationError::DuplicateRouteHalf {
                    boundary,
                    direction: RouteDirection::Outbound,
                });
            }
            if let (Some(inbound), Some(outbound)) = (inbound, outbound) {
                if !matches!(
                    (inbound.timing_domain(), outbound.timing_domain()),
                    (TimingDomain::Logical, TimingDomain::Logical)
                        | (TimingDomain::Physical, TimingDomain::Physical)
                ) {
                    return Err(ImageValidationError::RoutePairMismatch {
                        boundary,
                        field: "timing_domain",
                    });
                }
                if inbound.delay_nanos() != outbound.delay_nanos() {
                    return Err(ImageValidationError::RoutePairMismatch {
                        boundary,
                        field: "delay_nanos",
                    });
                }
            }
            route_offset += 1;
        }
        enclave_offset += 1;
    }
    Ok(())
}

/// Validates a Federate and its Enclaves before returning the ownership span end.
pub(super) const fn validate_federate_const<'a>(
    federate: &FederateImage<'a>,
    index: u32,
    table: &'static str,
    span_target: &'static str,
    enclaves: &[EnclaveImage<'a>],
) -> Result<usize, ImageValidationError<'a>> {
    let end = const_try!(validate_federate_metadata(
        federate,
        index,
        table,
        span_target,
    ));
    const_try!(validate_federate_enclaves(federate, index, table, enclaves,));
    Ok(end)
}

/// Checks whether the mode belongs to the specified index span.
const fn mode_span_contains(span: IndexSpan<ModeIndex>, mode: ModeIndex) -> bool {
    let dense_index = mode.as_u32() as usize;
    dense_index >= span.start() && dense_index < span.start().saturating_add(span.len())
}

/// Checks that a reaction exists and has the declared dependency level.
const fn validate_level_ref<'a>(
    table: &'static str,
    index: u32,
    entry: LevelReactionImage,
    image: &EnclaveImage<'a>,
) -> Result<(), ImageValidationError<'a>> {
    let reaction = const_try!(check_reaction_ref(
        table,
        index,
        "reaction",
        entry.reaction(),
        image.reactions,
    ));
    if reaction.dependency_level() != entry.level() {
        return Err(ImageValidationError::OwnershipMismatch {
            table,
            index,
            field: "dependency_level",
        });
    }
    Ok(())
}

/// Validates reaction references and strict order by dependency level and key.
const fn validate_levels<'a>(
    table: &'static str,
    start: u32,
    len: usize,
    values: &[LevelReactionImage],
    image: &EnclaveImage<'a>,
) -> Result<(), ImageValidationError<'a>> {
    let mut previous: Option<LevelReactionImage> = None;
    let mut position = 0;
    while position < len {
        let backing_index = start as usize + position;
        let entry = values[backing_index];
        let index = backing_index as u32;
        const_try!(validate_level_ref(table, index, entry, image));
        if let Some(before) = previous {
            if entry.const_eq(before) {
                return Err(ImageValidationError::DuplicateEntry { table, index });
            }
            if matches!(entry.const_cmp(before), core::cmp::Ordering::Less) {
                return Err(ImageValidationError::EntriesNotSorted { table, index });
            }
        }
        previous = Some(entry);
        position += 1;
    }
    Ok(())
}

/// Checks lifecycle trigger references and strict reaction order.
const fn validate_lifecycle<'a>(
    table: &'static str,
    start: u32,
    len: usize,
    values: &[LifecycleReactionImage],
    image: &EnclaveImage<'a>,
) -> Result<(), ImageValidationError<'a>> {
    let mut previous: Option<LevelReactionImage> = None;
    let mut position = 0;
    while position < len {
        let backing_index = start as usize + position;
        let entry = values[backing_index];
        let index = backing_index as u32;
        const_try!(check_action_ref(
            table,
            index,
            "action",
            entry.action(),
            image.actions,
        ));
        const_try!(validate_level_ref(table, index, entry.reaction(), image));
        if let Some(before) = previous {
            if entry.reaction().const_eq(before) {
                return Err(ImageValidationError::DuplicateEntry { table, index });
            }
            if matches!(
                entry.reaction().const_cmp(before),
                core::cmp::Ordering::Less
            ) {
                return Err(ImageValidationError::EntriesNotSorted { table, index });
            }
        }
        previous = Some(entry.reaction());
        position += 1;
    }
    Ok(())
}

/// Checks Enclave tables, ownership and references during constant evaluation.
pub(super) const fn validate_enclave_const<'a>(
    image: &EnclaveImage<'a>,
) -> Result<(), ImageValidationError<'a>> {
    const_try!(check_enclave_len("reactors", image.reactors.len()));
    const_try!(check_enclave_len("actions", image.actions.len()));
    const_try!(check_enclave_len("ports", image.ports.len()));
    const_try!(check_enclave_len("reactions", image.reactions.len()));
    const_try!(check_enclave_len("modes", image.modes.len()));
    const_try!(check_enclave_len("scopes", image.scopes.len()));
    const_try!(check_enclave_len("routes", image.routes.len()));
    const_try!(check_enclave_len(
        "required_bindings",
        image.required_bindings.len(),
    ));
    const_try!(check_reactor_ref(
        "image",
        0,
        "root_reactor",
        ReactorIndex::new(0),
        image.reactors,
    ));
    const_try!(validate_enclave_id(
        "enclave",
        0,
        image.enclave_id.as_str(),
        None,
    ));

    let reactors = image.reactors.as_slice();
    let actions = image.actions.as_slice();
    let ports = image.ports.as_slice();
    let reactions = image.reactions.as_slice();
    let modes = image.modes.as_slice();
    let scopes = image.scopes.as_slice();
    let routes = image.routes.as_slice();
    let bindings = image.required_bindings.as_slice();

    let mut mode_end = 0;
    let mut i = 0;
    while i < reactors.len() {
        let reactor = &reactors[i];
        let index = i as u32;
        let state_binding = const_try!(check_binding_ref(
            "reactors",
            index,
            "state_binding",
            reactor.state_binding(),
            image.required_bindings,
        ));
        if !matches!(state_binding.kind(), BindingKind::StateInitializer) {
            const_fail!(ImageValidationError::BindingKindMismatch {
                table: "reactors",
                index,
                field: "state_binding",
            });
        }
        if reactor.state_slot().as_u32() >= image.storage_bounds.state_slots() {
            const_fail!(ImageValidationError::StorageBoundExceeded {
                table: "reactors",
                index,
                kind: "state slots",
                slot: reactor.state_slot().as_u32(),
                bound: image.storage_bounds.state_slots(),
            });
        }
        let root_scope = const_try!(check_scope_ref(
            "reactors",
            index,
            "root_scope",
            reactor.root_scope(),
            image.scopes,
        ));
        if !root_scope.reactor().const_eq(ReactorIndex::new(index)) || root_scope.mode().is_some() {
            const_fail!(ImageValidationError::OwnershipMismatch {
                table: "reactors",
                index,
                field: "root_scope",
            });
        }
        const_try!(check_enclave_span(
            "reactors",
            index,
            "modes",
            "modes",
            reactor.modes(),
            modes.len(),
            &mut mode_end,
        ));
        if let Some(mode) = reactor.initial_mode() {
            const_try!(check_mode_ref(
                "reactors",
                index,
                "initial_mode",
                mode,
                image.modes,
            ));
            if !mode_span_contains(reactor.modes(), mode) {
                const_fail!(ImageValidationError::OwnershipMismatch {
                    table: "reactors",
                    index,
                    field: "initial_mode",
                });
            }
        }
        if let Some(bank) = reactor.bank() {
            if bank.total() == 0 || bank.index() >= bank.total() {
                const_fail!(ImageValidationError::InvalidBankInfo {
                    reactor: index,
                    index: bank.index(),
                    total: bank.total(),
                });
            }
        }
        i += 1;
    }

    let mut trigger_end = 0;
    i = 0;
    while i < actions.len() {
        let action = &actions[i];
        let index = i as u32;
        const_try!(check_scope_ref(
            "actions",
            index,
            "scope",
            action.scope(),
            image.scopes,
        ));
        if action.storage_slot().as_u32() >= image.storage_bounds.action_slots() {
            const_fail!(ImageValidationError::StorageBoundExceeded {
                table: "actions",
                index,
                kind: "action slots",
                slot: action.storage_slot().as_u32(),
                bound: image.storage_bounds.action_slots(),
            });
        }
        match (action.timing(), action.binding()) {
            (ActionTiming::Standard { .. }, Some(binding)) => {
                let binding = const_try!(check_binding_ref(
                    "actions",
                    index,
                    "binding",
                    binding,
                    image.required_bindings,
                ));
                if !matches!(binding.kind(), BindingKind::Action) {
                    const_fail!(ImageValidationError::BindingKindMismatch {
                        table: "actions",
                        index,
                        field: "binding",
                    });
                }
            }
            (ActionTiming::Standard { .. }, None)
            | (ActionTiming::Timer { .. } | ActionTiming::Shutdown, Some(_)) => {
                const_fail!(ImageValidationError::BindingPresenceMismatch {
                    table: "actions",
                    index,
                    field: "binding",
                });
            }
            (ActionTiming::Timer { .. } | ActionTiming::Shutdown, None) => {}
        }
        const_try!(check_enclave_range(
            "actions",
            index,
            "triggers",
            "reaction_triggers",
            action.triggers(),
            image.reaction_triggers.len(),
            &mut trigger_end,
        ));
        i += 1;
    }

    trigger_end = 0;
    i = 0;
    while i < ports.len() {
        let port = &ports[i];
        let index = i as u32;
        let binding = const_try!(check_binding_ref(
            "ports",
            index,
            "binding",
            port.binding(),
            image.required_bindings,
        ));
        if !matches!(binding.kind(), BindingKind::Port) {
            const_fail!(ImageValidationError::BindingKindMismatch {
                table: "ports",
                index,
                field: "binding",
            });
        }
        const_try!(check_scope_ref(
            "ports",
            index,
            "scope",
            port.scope(),
            image.scopes,
        ));
        const_try!(check_enclave_range(
            "ports",
            index,
            "triggers",
            "reaction_triggers",
            port.triggers(),
            image.reaction_triggers.len(),
            &mut trigger_end,
        ));
        i += 1;
    }

    let mut use_end = 0;
    let mut effect_end = 0;
    let mut action_end = 0;
    let mut reaction_mode_end = 0;
    i = 0;
    while i < reactions.len() {
        let reaction = &reactions[i];
        let index = i as u32;
        const_try!(check_reactor_ref(
            "reactions",
            index,
            "reactor",
            reaction.reactor(),
            image.reactors,
        ));
        let scope = const_try!(check_scope_ref(
            "reactions",
            index,
            "scope",
            reaction.scope(),
            image.scopes,
        ));
        let binding = const_try!(check_binding_ref(
            "reactions",
            index,
            "binding",
            reaction.binding(),
            image.required_bindings,
        ));
        if !matches!(binding.kind(), BindingKind::Reaction) {
            const_fail!(ImageValidationError::BindingKindMismatch {
                table: "reactions",
                index,
                field: "binding",
            });
        }
        if !scope.reactor().const_eq(reaction.reactor()) {
            const_fail!(ImageValidationError::OwnershipMismatch {
                table: "reactions",
                index,
                field: "scope.reactor",
            });
        }
        if let Some(effect) = reaction.mode_effect() {
            let target = const_try!(check_mode_ref(
                "reactions",
                index,
                "mode_effect.target",
                effect.target,
                image.modes,
            ));
            if !target.reactor().const_eq(reaction.reactor()) {
                const_fail!(ImageValidationError::OwnershipMismatch {
                    table: "reactions",
                    index,
                    field: "mode_effect.target.reactor",
                });
            }
        }
        const_try!(check_enclave_range(
            "reactions",
            index,
            "use_ports",
            "reaction_use_ports",
            reaction.use_ports(),
            image.reaction_use_ports.len(),
            &mut use_end,
        ));
        const_try!(check_enclave_range(
            "reactions",
            index,
            "effect_ports",
            "reaction_effect_ports",
            reaction.effect_ports(),
            image.reaction_effect_ports.len(),
            &mut effect_end,
        ));
        const_try!(check_enclave_range(
            "reactions",
            index,
            "actions",
            "reaction_actions",
            reaction.actions(),
            image.reaction_actions.len(),
            &mut action_end,
        ));
        const_try!(check_enclave_range(
            "reactions",
            index,
            "enabled_modes",
            "reaction_modes",
            reaction.enabled_modes(),
            image.reaction_modes.len(),
            &mut reaction_mode_end,
        ));
        i += 1;
    }

    i = 0;
    while i < modes.len() {
        let mode = modes[i];
        let index = i as u32;
        let reactor = const_try!(check_reactor_ref(
            "modes",
            index,
            "reactor",
            mode.reactor(),
            image.reactors,
        ));
        let scope = const_try!(check_scope_ref(
            "modes",
            index,
            "scope",
            mode.scope(),
            image.scopes,
        ));
        if !scope.reactor().const_eq(mode.reactor()) {
            const_fail!(ImageValidationError::OwnershipMismatch {
                table: "modes",
                index,
                field: "scope.reactor",
            });
        }
        match scope.mode() {
            Some(owner) if owner.const_eq(ModeIndex::new(index)) => {}
            _ => {
                const_fail!(ImageValidationError::OwnershipMismatch {
                    table: "modes",
                    index,
                    field: "scope.mode",
                });
            }
        }
        if !mode_span_contains(reactor.modes(), ModeIndex::new(index)) {
            const_fail!(ImageValidationError::OwnershipMismatch {
                table: "modes",
                index,
                field: "reactor.modes",
            });
        }
        i += 1;
    }

    let mut ends = [0_usize; 6];
    i = 0;
    while i < scopes.len() {
        let scope = &scopes[i];
        let index = i as u32;
        const_try!(check_reactor_ref(
            "scopes",
            index,
            "reactor",
            scope.reactor(),
            image.reactors,
        ));
        if let Some(parent) = scope.parent() {
            const_try!(check_scope_ref(
                "scopes",
                index,
                "parent",
                parent,
                image.scopes,
            ));
        }
        if let Some(mode) = scope.mode() {
            let owner = const_try!(check_mode_ref("scopes", index, "mode", mode, image.modes,));
            if !owner.scope().const_eq(ScopeIndex::new(index))
                || !owner.reactor().const_eq(scope.reactor())
            {
                const_fail!(ImageValidationError::OwnershipMismatch {
                    table: "scopes",
                    index,
                    field: "mode",
                });
            }
        }
        const_try!(check_enclave_range(
            "scopes",
            index,
            "descendants",
            "scope_descendants",
            scope.descendants(),
            image.scope_descendants.len(),
            &mut ends[0],
        ));
        const_try!(check_enclave_range(
            "scopes",
            index,
            "logical_actions",
            "scope_logical_actions",
            scope.logical_actions(),
            image.scope_logical_actions.len(),
            &mut ends[1],
        ));
        const_try!(check_enclave_range(
            "scopes",
            index,
            "timer_startups",
            "scope_timer_startups",
            scope.timer_startups(),
            image.scope_timer_startups.len(),
            &mut ends[2],
        ));
        const_try!(check_enclave_range(
            "scopes",
            index,
            "reset_reactions",
            "scope_reset_reactions",
            scope.reset_reactions(),
            image.scope_reset_reactions.len(),
            &mut ends[3],
        ));
        const_try!(check_enclave_range(
            "scopes",
            index,
            "startup_reactions",
            "scope_startup_reactions",
            scope.startup_reactions(),
            image.scope_startup_reactions.len(),
            &mut ends[4],
        ));
        const_try!(check_enclave_range(
            "scopes",
            index,
            "shutdown_reactions",
            "scope_shutdown_reactions",
            scope.shutdown_reactions(),
            image.scope_shutdown_reactions.len(),
            &mut ends[5],
        ));
        i += 1;
    }

    i = 0;
    while i < scopes.len() {
        let mut ancestor = Some(ScopeIndex::new(i as u32));
        let mut depth = 0;
        while depth < scopes.len() {
            ancestor = match ancestor {
                Some(key) => const_try!(check_scope_ref(
                    "scopes",
                    i as u32,
                    "parent",
                    key,
                    image.scopes,
                ))
                .parent(),
                None => None,
            };
            depth += 1;
        }
        if ancestor.is_some() {
            const_fail!(ImageValidationError::ScopeParentCycle { scope: i as u32 });
        }
        i += 1;
    }

    i = 0;
    while i < actions.len() {
        let range = actions[i].triggers();
        const_try!(validate_levels(
            "reaction_triggers",
            range.start(),
            range.len() as usize,
            image.reaction_triggers,
            image,
        ));
        i += 1;
    }
    i = 0;
    while i < ports.len() {
        let range = ports[i].triggers();
        const_try!(validate_levels(
            "reaction_triggers",
            range.start(),
            range.len() as usize,
            image.reaction_triggers,
            image,
        ));
        i += 1;
    }

    i = 0;
    while i < image.reaction_use_ports.len() {
        const_try!(check_port_ref(
            "reaction_use_ports",
            i as u32,
            "port",
            image.reaction_use_ports[i],
            image.ports,
        ));
        i += 1;
    }
    i = 0;
    while i < image.reaction_effect_ports.len() {
        const_try!(check_port_ref(
            "reaction_effect_ports",
            i as u32,
            "port",
            image.reaction_effect_ports[i],
            image.ports,
        ));
        i += 1;
    }
    i = 0;
    while i < image.reaction_actions.len() {
        const_try!(check_action_ref(
            "reaction_actions",
            i as u32,
            "action",
            image.reaction_actions[i],
            image.actions,
        ));
        i += 1;
    }
    i = 0;
    while i < image.reaction_modes.len() {
        const_try!(check_mode_ref(
            "reaction_modes",
            i as u32,
            "mode",
            image.reaction_modes[i],
            image.modes,
        ));
        i += 1;
    }

    i = 0;
    while i < reactions.len() {
        let reaction = &reactions[i];
        let range = reaction.enabled_modes();
        let mut position = 0;
        while position < range.len() as usize {
            let backing_index = range.start() as usize + position;
            let mode = image.reaction_modes[backing_index];
            let mode = const_try!(check_mode_ref(
                "reaction_modes",
                backing_index as u32,
                "mode",
                mode,
                image.modes,
            ));
            if !mode.reactor().const_eq(reaction.reactor()) {
                const_fail!(ImageValidationError::OwnershipMismatch {
                    table: "reactions",
                    index: i as u32,
                    field: "enabled_modes.reactor",
                });
            }
            position += 1;
        }
        i += 1;
    }

    i = 0;
    while i < image.scope_descendants.len() {
        const_try!(check_scope_ref(
            "scope_descendants",
            i as u32,
            "scope",
            image.scope_descendants[i],
            image.scopes,
        ));
        i += 1;
    }
    i = 0;
    while i < image.scope_logical_actions.len() {
        const_try!(check_action_ref(
            "scope_logical_actions",
            i as u32,
            "action",
            image.scope_logical_actions[i],
            image.actions,
        ));
        i += 1;
    }
    i = 0;
    while i < image.scope_timer_startups.len() {
        const_try!(check_action_ref(
            "scope_timer_startups",
            i as u32,
            "action",
            image.scope_timer_startups[i].action(),
            image.actions,
        ));
        i += 1;
    }

    i = 0;
    while i < scopes.len() {
        let scope = &scopes[i];
        let reset = scope.reset_reactions();
        const_try!(validate_levels(
            "scope_reset_reactions",
            reset.start(),
            reset.len() as usize,
            image.scope_reset_reactions,
            image,
        ));
        let startup = scope.startup_reactions();
        const_try!(validate_lifecycle(
            "scope_startup_reactions",
            startup.start(),
            startup.len() as usize,
            image.scope_startup_reactions,
            image,
        ));
        let shutdown = scope.shutdown_reactions();
        const_try!(validate_lifecycle(
            "scope_shutdown_reactions",
            shutdown.start(),
            shutdown.len() as usize,
            image.scope_shutdown_reactions,
            image,
        ));
        i += 1;
    }

    i = 0;
    while i < image.reaction_triggers.len() {
        const_try!(validate_level_ref(
            "reaction_triggers",
            i as u32,
            image.reaction_triggers[i],
            image,
        ));
        i += 1;
    }
    i = 0;
    while i < image.scope_reset_reactions.len() {
        const_try!(validate_level_ref(
            "scope_reset_reactions",
            i as u32,
            image.scope_reset_reactions[i],
            image,
        ));
        i += 1;
    }

    i = 0;
    while i < image.scope_startup_reactions.len() {
        let entry = image.scope_startup_reactions[i];
        const_try!(check_action_ref(
            "scope_startup_reactions",
            i as u32,
            "action",
            entry.action(),
            image.actions,
        ));
        const_try!(validate_level_ref(
            "scope_startup_reactions",
            i as u32,
            entry.reaction(),
            image,
        ));
        i += 1;
    }
    i = 0;
    while i < image.scope_shutdown_reactions.len() {
        let entry = image.scope_shutdown_reactions[i];
        const_try!(check_action_ref(
            "scope_shutdown_reactions",
            i as u32,
            "action",
            entry.action(),
            image.actions,
        ));
        const_try!(validate_level_ref(
            "scope_shutdown_reactions",
            i as u32,
            entry.reaction(),
            image,
        ));
        i += 1;
    }

    i = 0;
    while i < image.startup_actions.len() {
        const_try!(check_action_ref(
            "startup_actions",
            i as u32,
            "action",
            image.startup_actions[i].action(),
            image.actions,
        ));
        i += 1;
    }
    i = 0;
    while i < image.timer_startup_actions.len() {
        const_try!(check_action_ref(
            "timer_startup_actions",
            i as u32,
            "action",
            image.timer_startup_actions[i].action(),
            image.actions,
        ));
        i += 1;
    }
    const_try!(validate_lifecycle(
        "shutdown_reactions",
        0,
        image.shutdown_reactions.len(),
        image.shutdown_reactions,
        image,
    ));

    let mut previous_action: Option<ActionIndex> = None;
    i = 0;
    while i < image.shutdown_actions.len() {
        let action = image.shutdown_actions[i];
        const_try!(check_action_ref(
            "shutdown_actions",
            i as u32,
            "action",
            action,
            image.actions,
        ));
        if let Some(previous) = previous_action {
            if action.const_eq(previous) {
                const_fail!(ImageValidationError::DuplicateEntry {
                    table: "shutdown_actions",
                    index: i as u32,
                });
            }
            if matches!(action.const_cmp(previous), core::cmp::Ordering::Less) {
                const_fail!(ImageValidationError::EntriesNotSorted {
                    table: "shutdown_actions",
                    index: i as u32,
                });
            }
        }
        previous_action = Some(action);
        i += 1;
    }

    let mut previous_route: Option<(&str, RouteDirection)> = None;
    i = 0;
    while i < routes.len() {
        let route = &routes[i];
        let id = route.boundary().as_str();
        if !valid_id(id) {
            const_fail!(ImageValidationError::InvalidStableId {
                kind: "boundary",
                index: i as u32,
                id,
            });
        }
        if let Some((previous_id, previous_direction)) = previous_route {
            let ordering = compare_utf8(id, previous_id);
            if ordering < 0 {
                const_fail!(ImageValidationError::StableIdsNotSorted {
                    kind: "boundary",
                    index: i as u32,
                    id,
                });
            }
            if ordering == 0
                && matches!(
                    (route.direction(), previous_direction),
                    (RouteDirection::Inbound, RouteDirection::Inbound)
                        | (RouteDirection::Outbound, RouteDirection::Outbound)
                )
            {
                const_fail!(ImageValidationError::DuplicateRouteHalf {
                    boundary: id,
                    direction: route.direction(),
                });
            }
            if ordering == 0 && matches!(previous_direction, RouteDirection::Outbound) {
                const_fail!(ImageValidationError::EntriesNotSorted {
                    table: "routes",
                    index: i as u32,
                });
            }
        }
        previous_route = Some((id, route.direction()));
        const_try!(check_port_ref(
            "routes",
            i as u32,
            "local_port",
            route.local_port(),
            image.ports,
        ));
        i += 1;
    }

    let mut previous_binding = None;
    i = 0;
    while i < bindings.len() {
        let id = bindings[i].id().as_str();
        const_try!(validate_enclave_id(
            "binding",
            i as u32,
            id,
            previous_binding,
        ));
        previous_binding = Some(id);
        i += 1;
    }
    Ok(())
}
