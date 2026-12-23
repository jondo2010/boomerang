//! Resolve Enclave ownership independently of transport and target choices.

use super::{
    ApplicationTopology, BoundaryId, FederateId, PlacementAssignment, PlacementGroupId, ReactorId,
    ResolveError, StableEnclaveId,
};
use std::collections::{BTreeMap, BTreeSet};

/// Placement assignments and the connections that require network bindings.
#[derive(Debug)]
pub struct PlacementPlan {
    /// One assignment for each topology placement group, in stable group order.
    pub placements: Vec<PlacementAssignment>,
    /// Exactly the connections whose endpoints belong to different Federates.
    pub boundaries: BTreeSet<BoundaryId>,
}

/// Resolve group ownership before identifying network boundaries.
pub(in crate::compiler) fn place_enclaves(
    topology: &ApplicationTopology,
    default: Option<FederateId>,
    assignments: impl IntoIterator<Item = (StableEnclaveId, FederateId)>,
) -> Result<PlacementPlan, ResolveError> {
    let mut owners = BTreeMap::new();
    for (enclave, federate) in assignments {
        if topology.enclave(&enclave).is_none() {
            return Err(ResolveError::UnknownEnclavePlacement { enclave });
        }
        if owners.insert(enclave.clone(), federate).is_some() {
            return Err(ResolveError::DuplicateEnclavePlacement { enclave });
        }
    }
    let mut groups = BTreeMap::new();
    let mut reactor_federates = BTreeMap::new();
    for (id, _) in topology.reactors() {
        let reactor = topology
            .membership(id)
            .ok_or_else(|| ResolveError::UnplacedReactor {
                reactor: id.clone(),
            })?;
        let group = reactor
            .placement_group()
            .ok_or_else(|| ResolveError::UnplacedReactor {
                reactor: id.clone(),
            })?;
        let owner = owners
            .get(reactor.enclave())
            .or(default.as_ref())
            .ok_or_else(|| ResolveError::MissingPlacementAssignment {
                placement_group: group.clone(),
            })?;
        reactor_federates.insert(id, owner);
        if let Some(first) = groups.insert(group, owner) {
            if first != owner {
                return Err(ResolveError::ConflictingPlacement {
                    placement_group: group.clone(),
                    first: first.clone(),
                    second: owner.clone(),
                });
            }
        }
    }
    // Parent groups can exist without directly owning a reactor.
    let mut placements = Vec::new();
    for (group, _) in topology.placement_groups() {
        let owner = groups
            .get(group)
            .copied()
            .or(default.as_ref())
            .ok_or_else(|| ResolveError::MissingPlacementAssignment {
                placement_group: group.clone(),
            })?;
        placements.push(PlacementAssignment::new(group.clone(), owner.clone()));
    }
    Ok(PlacementPlan {
        placements,
        boundaries: network_boundaries(topology, &reactor_federates),
    })
}

/// Check that explicit group assignments keep each Enclave on one Federate.
pub(super) fn cross_federate_boundaries(
    topology: &ApplicationTopology,
    placements: &BTreeMap<PlacementGroupId, PlacementAssignment>,
) -> Result<BTreeSet<BoundaryId>, ResolveError> {
    let mut reactor_federates = BTreeMap::new();
    let mut enclave_federates = BTreeMap::new();
    for (reactor_id, _) in topology.reactors() {
        let reactor =
            topology
                .membership(reactor_id)
                .ok_or_else(|| ResolveError::UnplacedReactor {
                    reactor: reactor_id.clone(),
                })?;
        let placement_group =
            reactor
                .placement_group()
                .ok_or_else(|| ResolveError::UnplacedReactor {
                    reactor: reactor_id.clone(),
                })?;
        let federate = placements
            .get(placement_group)
            .expect("all topology placement groups are assigned")
            .federate();
        reactor_federates.insert(reactor_id, federate);

        if let Some(first) = enclave_federates.insert(reactor.enclave(), federate) {
            if first != federate {
                return Err(ResolveError::SplitEnclave {
                    enclave: reactor.enclave().clone(),
                    first: first.clone(),
                    second: federate.clone(),
                });
            }
        }
    }

    Ok(network_boundaries(topology, &reactor_federates))
}

/// Both deployment APIs select exactly the connections between different owners.
fn network_boundaries(
    topology: &ApplicationTopology,
    owners: &BTreeMap<&ReactorId, &FederateId>,
) -> BTreeSet<BoundaryId> {
    let owner = |port| {
        let reactor = topology
            .port(port)
            .expect("validated connection endpoint")
            .reactor();
        owners[reactor]
    };
    topology
        .connections()
        .filter(|(_, connection)| owner(connection.source()) != owner(connection.target()))
        .map(|(id, _)| id.clone())
        .collect()
}
