//! Validate membership and table references before a deployment uses the image.

use super::*;

/// Checks that every row fits the table's key domain.
fn check_len<K: Key>(table: &'static str, len: usize) -> Result<(), ImageValidationError<'static>> {
    if len > K::MAX_LEN {
        Err(ImageValidationError::TableTooLarge { table })
    } else {
        Ok(())
    }
}

/// Reports the source field if its key falls outside the target table.
fn check_ref<'a, K: Key, V>(
    table: &'static str,
    index: u32,
    field: &'static str,
    target: &'static str,
    value: K,
    values: TinyMapRef<'_, K, V>,
) -> Result<(), ImageValidationError<'a>> {
    if values.get(value).is_none() {
        Err(ImageValidationError::ReferenceOutOfBounds {
            table,
            index,
            field,
            target,
            referenced: u32::try_from(value.index()).unwrap_or(u32::MAX),
        })
    } else {
        Ok(())
    }
}

/// Checks range bounds and advances the lower limit for the next disjoint range.
fn check_range<'a, T>(
    table: &'static str,
    index: u32,
    field: &'static str,
    target: &'static str,
    range: SliceRange<T>,
    len: usize,
    previous_end: &mut usize,
) -> Result<(), ImageValidationError<'a>> {
    let end = range.checked_end();
    if end.map(|end| end <= len) != Some(true) {
        return Err(ImageValidationError::RangeOutOfBounds {
            table,
            index,
            field,
            target,
            start: range.start() as usize,
            len: range.len() as usize,
        });
    }
    if (range.start() as usize) < *previous_end {
        return Err(ImageValidationError::RangesNotMonotonic {
            table,
            index,
            field,
            start: range.start() as usize,
            previous_end: *previous_end,
        });
    }
    *previous_end = end.unwrap();
    Ok(())
}

/// Decodes one scalar and its byte width at a valid UTF-8 character boundary.
const fn utf8_scalar(bytes: &[u8], offset: usize) -> (u32, usize) {
    let first = bytes[offset];
    if first < 0x80 {
        (first as u32, 1)
    } else if first < 0xe0 {
        (
            ((first & 0x1f) as u32) << 6 | (bytes[offset + 1] & 0x3f) as u32,
            2,
        )
    } else if first < 0xf0 {
        (
            ((first & 0x0f) as u32) << 12
                | ((bytes[offset + 1] & 0x3f) as u32) << 6
                | (bytes[offset + 2] & 0x3f) as u32,
            3,
        )
    } else {
        (
            ((first & 0x07) as u32) << 18
                | ((bytes[offset + 1] & 0x3f) as u32) << 12
                | ((bytes[offset + 2] & 0x3f) as u32) << 6
                | (bytes[offset + 3] & 0x3f) as u32,
            4,
        )
    }
}

/// Recognizes Unicode control codes that stable identities exclude.
const fn unicode_control(value: u32) -> bool {
    value <= 0x1f || (value >= 0x7f && value <= 0x9f)
}

/// Recognizes Unicode whitespace for identity boundary checks.
const fn unicode_whitespace(value: u32) -> bool {
    matches!(
        value,
        0x0009..=0x000d
            | 0x0020
            | 0x0085
            | 0x00a0
            | 0x1680
            | 0x2000..=0x200a
            | 0x2028
            | 0x2029
            | 0x202f
            | 0x205f
            | 0x3000
    )
}

/// Rejects empty identities, control characters and leading or trailing whitespace.
pub(super) const fn valid_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() {
        return false;
    }

    let mut offset = 0;
    while offset < bytes.len() {
        let (scalar, width) = utf8_scalar(bytes, offset);
        if unicode_control(scalar)
            || ((offset == 0 || offset + width == bytes.len()) && unicode_whitespace(scalar))
        {
            return false;
        }
        offset += width;
    }
    true
}

/// Checks identity syntax and strict table order.
fn validate_id<'a>(
    kind: &'static str,
    index: u32,
    id: &'a str,
    previous: &mut Option<&'a str>,
) -> Result<(), ImageValidationError<'a>> {
    if !valid_id(id) {
        return Err(ImageValidationError::InvalidStableId { kind, index, id });
    }
    validate_id_order(kind, index, id, previous)
}

/// Rejects duplicates and descending identities before advancing the comparison point.
fn validate_id_order<'a>(
    kind: &'static str,
    index: u32,
    id: &'a str,
    previous: &mut Option<&'a str>,
) -> Result<(), ImageValidationError<'a>> {
    if let Some(before) = *previous {
        if id == before {
            return Err(ImageValidationError::DuplicateStableId { kind, index, id });
        }
        if id < before {
            return Err(ImageValidationError::StableIdsNotSorted { kind, index, id });
        }
    }
    *previous = Some(id);
    Ok(())
}

/// Checks the RTI key domain, identity syntax and strict ordering.
pub(super) fn validate_rti_identity_table<'a, K: Key>(
    table: &'static str,
    kind: &'static str,
    values: IdentityTable<'a, K>,
) -> Result<(), ImageValidationError<'a>> {
    check_len::<K>(table, values.len())?;
    let mut previous = None;
    for (index, id) in values.values().copied().enumerate() {
        validate_id(kind, index as u32, id, &mut previous)?;
    }
    Ok(())
}

/// Checks that a member range starts at the previous end and fits its table.
fn check_rti_range<'a, T>(
    index: u32,
    field: &'static str,
    target: &'static str,
    range: SliceRange<T>,
    len: usize,
    previous_end: &mut usize,
) -> Result<(), ImageValidationError<'a>> {
    if range.start() as usize != *previous_end {
        return Err(ImageValidationError::OwnershipMismatch {
            table: "coordination.rti.members",
            index,
            field,
        });
    }
    check_range(
        "coordination.rti.members",
        index,
        field,
        target,
        range,
        len,
        previous_end,
    )
}

/// Checks that RTI member references exist and increase strictly.
fn validate_rti_federate_refs<'a>(
    table: &'static str,
    offset: u32,
    values: impl Iterator<Item = FederateIndex>,
    federates: TinyMapRef<'_, FederateIndex, RtiMemberImage>,
) -> Result<(), ImageValidationError<'a>> {
    let mut previous = None;
    for (position, value) in values.enumerate() {
        let index = offset + position as u32;
        check_ref(table, index, "federate", "federates", value, federates)?;
        if let Some(before) = previous {
            if value == before {
                return Err(ImageValidationError::DuplicateEntry { table, index });
            }
            if value < before {
                return Err(ImageValidationError::EntriesNotSorted { table, index });
            }
        }
        previous = Some(value);
    }
    Ok(())
}

/// Checks that the member identity and coordination tables share one complete domain.
pub(super) fn validate_rti_member_count<'a>(
    rti: &RtiImage<'a>,
    member_count: usize,
) -> Result<(), ImageValidationError<'a>> {
    if rti.members.len() != member_count {
        return Err(ImageValidationError::OwnershipMismatch {
            table: "coordination.rti",
            index: 0,
            field: "members",
        });
    }
    Ok(())
}

/// Checks projection-local structure without requiring any Enclave scheduler images.
pub(super) fn validate_rti<'a>(rti: &RtiImage<'a>) -> Result<(), ImageValidationError<'a>> {
    check_len::<FederateIndex>("coordination.rti.members", rti.members.len())?;
    check_len::<RtiRouteIndex>("coordination.rti.routes", rti.routes.len())?;
    check_len::<FederateIndex>("coordination.rti.dependencies", rti.dependencies.len())?;
    check_len::<FederateIndex>(
        "coordination.rti.affected_downstream",
        rti.affected_downstream.len(),
    )?;
    macro_rules! identities { ($($table:literal, $kind:literal, $values:expr);+ $(;)?) => {
        $(validate_rti_identity_table($table, $kind, $values)?;)+
    }; }
    identities! {
        "coordination.rti.flows", "flow", rti.flows; "coordination.rti.physical_boundaries", "physical boundary", rti.physical_boundaries;
        "coordination.rti.transport_capabilities", "transport capability", rti.transport_capabilities; "coordination.rti.codec_capabilities", "codec capability", rti.codec_capabilities;
    }
    let mut dependency_end = 0;
    let mut downstream_end = 0;
    for (position, member) in rti.members.values().enumerate() {
        let index = position as u32;
        for (field, range) in [
            ("direct_incoming", member.direct_incoming),
            ("transitive_incoming", member.transitive_incoming),
        ] {
            check_rti_range(
                index,
                field,
                "coordination.rti.dependencies",
                range,
                rti.dependencies.len(),
                &mut dependency_end,
            )?;
            let dependencies = range
                .get(rti.dependencies)
                .expect("checked RTI dependency range");
            validate_rti_federate_refs(
                "coordination.rti.dependencies",
                range.start(),
                dependencies.iter().map(|value| value.source()),
                rti.members,
            )?;
        }
        check_rti_range(
            index,
            "affected_downstream",
            "coordination.rti.affected_downstream",
            member.affected_downstream,
            rti.affected_downstream.len(),
            &mut downstream_end,
        )?;
        let downstream = member
            .affected_downstream
            .get(rti.affected_downstream)
            .expect("checked RTI downstream range");
        validate_rti_federate_refs(
            "coordination.rti.affected_downstream",
            member.affected_downstream.start(),
            downstream.iter().copied(),
            rti.members,
        )?;
    }
    for (field, end, len) in [
        ("dependencies", dependency_end, rti.dependencies.len()),
        (
            "affected_downstream",
            downstream_end,
            rti.affected_downstream.len(),
        ),
    ] {
        if end != len {
            return Err(ImageValidationError::OwnershipMismatch {
                table: "coordination.rti",
                index: 0,
                field,
            });
        }
    }
    let mut previous_boundary = None;
    for (route_index, route) in rti.routes.iter() {
        let index = route_index.as_u32();
        let boundary = route.boundary;
        validate_id(
            "RTI boundary",
            index,
            boundary.as_str(),
            &mut previous_boundary,
        )?;
        check_ref(
            "coordination.rti.routes",
            index,
            "flow",
            "coordination.rti.flows",
            route.flow,
            rti.flows,
        )?;
        check_ref(
            "coordination.rti.routes",
            index,
            "transport_capability",
            "coordination.rti.transport_capabilities",
            route.transport_capability,
            rti.transport_capabilities,
        )?;
        check_ref(
            "coordination.rti.routes",
            index,
            "codec_capability",
            "coordination.rti.codec_capabilities",
            route.codec_capability,
            rti.codec_capabilities,
        )?;
        check_ref(
            "coordination.rti.routes",
            index,
            "source",
            "federates",
            route.source,
            rti.members,
        )?;
        check_ref(
            "coordination.rti.routes",
            index,
            "target",
            "federates",
            route.target,
            rti.members,
        )?;
        if let Some(value) = route.physical_input {
            check_ref(
                "coordination.rti.routes",
                index,
                "physical_input",
                "coordination.rti.physical_boundaries",
                value,
                rti.physical_boundaries,
            )?;
        }
        if let Some(value) = route.physical_output {
            check_ref(
                "coordination.rti.routes",
                index,
                "physical_output",
                "coordination.rti.physical_boundaries",
                value,
                rti.physical_boundaries,
            )?;
        }
    }
    Ok(())
}

/// Checks the projection against the canonical federation produced during compilation.
fn validate_rti_federation<'a>(
    image: &CompiledDeploymentImage<'a>,
    rti: &RtiImage<'a>,
) -> Result<(), ImageValidationError<'a>> {
    if rti.routes.len() != image.federation.edges.len() {
        return Err(ImageValidationError::OwnershipMismatch {
            table: "coordination.rti",
            index: 0,
            field: "routes",
        });
    }
    for (position, (route, edge)) in rti.routes.values().zip(image.federation.edges).enumerate() {
        if route.boundary != edge.boundary()
            || route.source != edge.source()
            || route.target != edge.target()
            || route.delay_nanos() != edge.delay_nanos()
        {
            return Err(ImageValidationError::OwnershipMismatch {
                table: "coordination.rti.routes",
                index: position as u32,
                field: "federation",
            });
        }
    }
    Ok(())
}

/// Validates deployment ownership, identities, federation edges, and nested images.
pub(super) fn validate_compiled_deployment<'a>(
    image: &CompiledDeploymentImage<'a>,
) -> Result<(), ImageValidationError<'a>> {
    check_len::<FederateIndex>("federates", image.federates.len())?;
    check_len::<EnclaveIndex>("enclaves", image.enclaves.len())?;
    check_len::<FederateIndex>("federation.members", image.federation.members.len())?;

    let mut previous_federate = None;
    let mut enclave_end = 0;
    for (i, federate) in image.federates.values().enumerate() {
        let index = i as u32;
        let id = federate.id();
        let end = validate_federate_metadata(federate, index, "federates", "enclaves")?;
        if end > image.enclaves.len() {
            return Err(ImageValidationError::RangeOutOfBounds {
                table: "federates",
                index,
                field: "enclaves",
                target: "enclaves",
                start: federate.enclaves().start(),
                len: federate.enclaves().len(),
            });
        }
        validate_id_order("federate", index, id.as_str(), &mut previous_federate)?;
        if federate.enclaves().start() != enclave_end {
            return Err(ImageValidationError::OwnershipMismatch {
                table: "federates",
                index,
                field: "enclaves",
            });
        }
        validate_federate_enclaves(
            federate,
            index,
            "federates",
            &image.enclaves.as_slice()[federate.enclaves().start()..end],
        )?;
        enclave_end = end;
    }
    if enclave_end != image.enclaves.len() {
        return Err(ImageValidationError::OwnershipMismatch {
            table: "image",
            index: 0,
            field: "enclaves",
        });
    }

    if image.federation.members.len() != image.federates.len() {
        return Err(ImageValidationError::OwnershipMismatch {
            table: "federation",
            index: 0,
            field: "members",
        });
    }
    for (i, member) in image.federation.members.iter().copied().enumerate() {
        check_ref(
            "federation.members",
            i as u32,
            "federate",
            "federates",
            member,
            image.federates,
        )?;
        if member.as_u32() != i as u32 {
            return Err(ImageValidationError::EntriesNotSorted {
                table: "federation.members",
                index: i as u32,
            });
        }
    }

    let mut previous_boundary = None;
    for (i, edge) in image.federation.edges.iter().enumerate() {
        let index = i as u32;
        check_ref(
            "federation.edges",
            index,
            "source",
            "federates",
            edge.source(),
            image.federates,
        )?;
        check_ref(
            "federation.edges",
            index,
            "target",
            "federates",
            edge.target(),
            image.federates,
        )?;
        let boundary = edge.boundary();
        validate_id(
            "federation boundary",
            index,
            boundary.as_str(),
            &mut previous_boundary,
        )?;
    }

    match &image.coordination {
        CoordinationProjection::Local if image.federates.len() == 1 => {}
        CoordinationProjection::CentralRti(rti) => {
            validate_rti_member_count(rti, image.federates.len())?;
            validate_rti(rti)?;
            validate_rti_federation(image, rti)?;
            if image.federates.len() <= 1 {
                return Err(ImageValidationError::OwnershipMismatch {
                    table: "coordination",
                    index: 0,
                    field: "kind",
                });
            }
        }
        _ => {
            return Err(ImageValidationError::OwnershipMismatch {
                table: "coordination",
                index: 0,
                field: "kind",
            })
        }
    }

    validate_route_pairs(image)?;
    Ok(())
}

/// Validates that every deployment boundary has one matching route half per direction.
fn validate_route_pairs<'a>(
    image: &CompiledDeploymentImage<'a>,
) -> Result<(), ImageValidationError<'a>> {
    for enclave in image.enclaves.values() {
        for route in enclave.routes.values() {
            let boundary = route.boundary();
            let mut inbound = None;
            let mut outbound = None;
            let mut inbound_count = 0_usize;
            let mut outbound_count = 0_usize;
            for candidate_enclave in image.enclaves.values() {
                for candidate in candidate_enclave.routes.values() {
                    let candidate_boundary = candidate.boundary();
                    if candidate_boundary != boundary {
                        continue;
                    }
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
            }
            if inbound_count > 1 {
                return Err(ImageValidationError::DuplicateRouteHalf {
                    boundary: boundary.as_str(),
                    direction: RouteDirection::Inbound,
                });
            }
            if outbound_count > 1 {
                return Err(ImageValidationError::DuplicateRouteHalf {
                    boundary: boundary.as_str(),
                    direction: RouteDirection::Outbound,
                });
            }
            let (Some(inbound), Some(outbound)) = (inbound, outbound) else {
                return Err(ImageValidationError::UnpairedRoute {
                    boundary: boundary.as_str(),
                    direction: route.direction(),
                });
            };
            if inbound.timing_domain() != outbound.timing_domain() {
                return Err(ImageValidationError::RoutePairMismatch {
                    boundary: boundary.as_str(),
                    field: "timing_domain",
                });
            }
            if inbound.delay_nanos() != outbound.delay_nanos() {
                return Err(ImageValidationError::RoutePairMismatch {
                    boundary: boundary.as_str(),
                    field: "delay_nanos",
                });
            }
        }
    }
    Ok(())
}
