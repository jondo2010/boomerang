//! Match every typed endpoint against its scheduler and the admitted member.
use super::{FederateError, WireContract};
use boomerang_runtime_types::image::{
    FederateIndex, RouteDirection, RouteImage, RouteIndex, RtiRouteImage, RtiRouteIndex,
};
use std::collections::BTreeSet;
use tinymap::TinyMapRef;

/// Scheduler key, typed adapter direction and optional network key.
pub(super) type Endpoint = (RouteIndex, RouteDirection, Option<RtiRouteIndex>);

/// Network keys remain unique across all Enclaves of the member.
pub(super) struct Preflight {
    /// Exact table used by the admitted TCP channel.
    routes: TinyMapRef<'static, RtiRouteIndex, RtiRouteImage<'static>>,
    /// Owner of every endpoint in this registration.
    member: FederateIndex,
    /// Network routes already bound by the member.
    bound: BTreeSet<RtiRouteIndex>,
}

impl Preflight {
    /// Start with no registered codecs.
    pub(super) fn new(contract: &WireContract<'static>, member: FederateIndex) -> Self {
        Self {
            routes: contract.routes(),
            member,
            bound: BTreeSet::new(),
        }
    }

    /// Check the concrete bindings before any reactor factory runs.
    pub(super) fn check(
        &mut self,
        routes: TinyMapRef<'_, RouteIndex, RouteImage<'_>>,
        endpoints: impl Iterator<Item = Endpoint>,
    ) -> Result<(), FederateError> {
        let mut seen = BTreeSet::new();
        for (local, direction, wire) in endpoints {
            let route = routes
                .get(local)
                .ok_or(FederateError::Protocol("unknown scheduler route"))?;
            if route.direction() != direction || !seen.insert(local) {
                return Err(FederateError::Protocol(
                    "duplicate or reversed scheduler route",
                ));
            }
            let Some(key) = wire else {
                if self
                    .routes
                    .values()
                    .any(|r| r.boundary_identity() == route.boundary_identity())
                {
                    return Err(FederateError::Protocol("network route requires a codec"));
                }
                continue;
            };
            let row = self
                .routes
                .get(key)
                .ok_or(FederateError::Protocol("unknown network route"))?;
            let owner = match direction {
                RouteDirection::Inbound => row.target(),
                RouteDirection::Outbound => row.source(),
            };
            if owner != self.member
                || row.boundary_identity() != route.boundary_identity()
                || row.delay_nanos() != route.delay_nanos()
                || !self.bound.insert(key)
            {
                return Err(FederateError::Protocol("invalid member route binding"));
            }
        }
        if seen.len() != routes.len() {
            return Err(FederateError::Protocol("missing scheduler route binding"));
        }
        Ok(())
    }

    /// Reject a missing network endpoint even when a whole Enclave was omitted.
    pub(super) fn complete(&self) -> Result<(), FederateError> {
        for (key, row) in self.routes.iter() {
            if (row.source() == self.member || row.target() == self.member)
                && !self.bound.contains(&key)
            {
                return Err(FederateError::Protocol("missing network route binding"));
            }
        }
        Ok(())
    }
}

/// Check both directions against the same wire identity. Missing, extra and
/// foreign bindings must fail even if their scheduler key exists.
#[test]
fn member_requires_exact_route_bindings() {
    use boomerang_runtime_types::image::*;
    const SOURCE: FederateIndex = FederateIndex::new(0);
    const SINK: FederateIndex = FederateIndex::new(1);
    const PIPE: BoundaryId = BoundaryId::new("pipe");
    static NETWORK: [RtiRouteImage; 1] = [RtiRouteImage::new(
        PIPE,
        FlowIndex::new(0),
        None,
        None,
        BoundaryFailurePolicy::PropagateStop,
        TransportPolicy::ReliableOrderedFramed,
        CodecPolicy::CanonicalBounded,
        TimingPolicy::BestEffort,
        SecurityPolicy::None,
        TransportCapabilityIndex::new(0),
        CodecCapabilityIndex::new(0),
        SOURCE,
        SINK,
        0,
    )];
    for (direction, owner, foreign) in [
        (RouteDirection::Inbound, SINK, SOURCE),
        (RouteDirection::Outbound, SOURCE, SINK),
    ] {
        let check = |member| Preflight {
            routes: TinyMapRef::from_slice(&NETWORK),
            member,
            bound: BTreeSet::new(),
        };
        let image = [RouteImage::new(
            PIPE,
            PortIndex::new(0),
            direction,
            TimingDomain::Logical,
            0,
        )];
        let routes = TinyMapRef::from_slice(&image);
        let endpoint = (RouteIndex::new(0), direction, Some(RtiRouteIndex::new(0)));
        let mut valid = check(owner);
        assert!(valid.complete().is_err());
        valid.check(routes, [endpoint].into_iter()).unwrap();
        valid.complete().unwrap();
        assert!(check(foreign)
            .check(routes, [endpoint].into_iter())
            .is_err());
        for invalid in [
            vec![],
            vec![endpoint, endpoint],
            vec![(endpoint.0, direction, None)],
            vec![(endpoint.0, direction, Some(RtiRouteIndex::new(1)))],
            vec![(RouteIndex::new(1), direction, endpoint.2)],
        ] {
            assert!(check(owner).check(routes, invalid.into_iter()).is_err());
        }
    }
}
