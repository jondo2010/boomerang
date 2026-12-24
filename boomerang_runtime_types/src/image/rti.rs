//! Immutable tables consumed by a generated central RTI binary.
//!
//! Host compilation first performs the authoritative, backend-neutral federation
//! analysis. A central-backend adapter then maps its stable identities exactly once
//! into the dense keys stored here. [`RtiImage`] therefore contains dependency and
//! reachability results, but no graph representation or graph algorithms.
//!
//! A generated RTI launcher embeds these tables alongside the selected protocol and
//! transport implementation. Mutable session state remains separate: grants,
//! membership epochs, in-transit tags, queues, sockets, and secrets are never part of
//! this image.
//!
//! ## Routes and flows
//!
//! A **route** is one concrete directed cross-Federate boundary hop. It has one stable
//! boundary identity, source and target Federates, direct delay, policy selection, and
//! transport/codec capabilities. A **flow** is the stable end-to-end application identity
//! that groups one or more such routes. Consequently, routes and flows are not one-to-one:
//! several sequential or parallel routes can carry the same flow.
//! [`RtiRouteIndex`] selects one complete deployment-wide route here; it is a different domain
//! from [`crate::image::RouteIndex`], which selects one local scheduler route half inside an
//! Enclave image.
//!
//! For example, an application flow can cross three Federates through two routes:
//!
//! ```text
//! flow "sensor-control"
//!   route "sensor-reading":  sensor     -> controller
//!   route "actuator-command": controller -> actuator
//! ```
//!
//! [`RtiImage`] stores `"sensor-control"` once in its flow table, while both
//! [`RtiRouteImage`] records reference that entry through the same [`FlowIndex`]. Each route
//! still retains its own boundary identity and route-specific settings. The flow association
//! is preserved metadata; it does not ask the RTI image to reconstruct or analyze a flow graph.

use super::{
    BoundaryFailurePolicy, BoundaryId, CodecPolicy, FederateIndex, RecoveryPolicy, SecurityPolicy,
    TimingPolicy, TransportPolicy,
};
use tinymap::{SliceRange, TinyMapRef};

tinymap::key_type!(
    /// Dense image-local index of one deployment-wide cross-Federate RTI route.
    ///
    /// One `RtiRouteIndex` selects one complete directed boundary hop in [`RtiImage`]. It must not
    /// be confused with [`crate::image::RouteIndex`], whose domain contains enclave-local
    /// scheduler route halves. The stable boundary identity remains the external/serialized
    /// identity; this key is only a compact handle within one compiled RTI image and its
    /// associated runtime state.
    pub RtiRouteIndex
);
tinymap::key_type!(pub FlowIndex);
tinymap::key_type!(pub PhysicalBoundaryIndex);
tinymap::key_type!(pub TransportCapabilityIndex);
tinymap::key_type!(pub CodecCapabilityIndex);

/// A dense typed-key table of borrowed stable identities.
pub type IdentityTable<'a, K> = TinyMapRef<'a, K, &'a str>;

/// One precomputed incoming dependency in dense Federate coordinates.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RtiDependencyImage {
    /// Dense source Federate local to this compiled deployment.
    source: FederateIndex,
    /// Minimum logical delay from the source to the owning target.
    delay_nanos: u64,
}

impl RtiDependencyImage {
    /// Creates one precomputed dependency record.
    #[must_use]
    pub const fn new(source: FederateIndex, delay_nanos: u64) -> Self {
        Self {
            source,
            delay_nanos,
        }
    }

    /// Returns the dense source Federate.
    #[must_use]
    pub const fn source(self) -> FederateIndex {
        self.source
    }

    /// Returns the minimum logical delay in nanoseconds.
    #[must_use]
    pub const fn delay_nanos(self) -> u64 {
        self.delay_nanos
    }
}

/// Precomputed coordination ranges owned by one dense Federate entry.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RtiMemberImage {
    /// Maximum distinct destination tags awaiting cumulative completion at the RTI.
    pub(super) in_transit_capacity: u32,
    /// Explicit recovery policy selected for this Federate.
    pub(super) recovery: RecoveryPolicy,
    /// Direct incoming dependencies grouped by this target Federate.
    pub(super) direct_incoming: SliceRange<RtiDependencyImage>,
    /// Transitive incoming dependencies grouped by this target Federate.
    pub(super) transitive_incoming: SliceRange<RtiDependencyImage>,
    /// Reachable downstream Federates grouped by this source Federate.
    pub(super) affected_downstream: SliceRange<FederateIndex>,
}

/// A borrowed cross-Federate route image.
pub type RtiRouteImage<'a> = RtiRouteRecord<BoundaryId<'a>>;

/// One concrete directed cross-Federate boundary hop.
///
/// [`RtiRouteIndex`] selects this deployment-wide record. Every route has its own stable boundary
/// identity and route-specific settings. Its [`FlowIndex`] can be shared with other sequential or
/// parallel routes belonging to the same end-to-end application flow.
///
/// `B` selects identity storage. Host compilers retain validated structured identities.
/// Runtime images borrow canonical text through the corresponding image alias.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RtiRouteRecord<B> {
    /// Stable identity of this concrete boundary hop.
    pub(super) boundary: B,
    /// Dense end-to-end application flow grouping this route with related hops.
    pub(super) flow: FlowIndex,
    /// Optional dense physical input identity.
    pub(super) physical_input: Option<PhysicalBoundaryIndex>,
    /// Optional dense physical output identity.
    pub(super) physical_output: Option<PhysicalBoundaryIndex>,
    /// Boundary-failure behavior selected for this route.
    pub(super) failure_policy: BoundaryFailurePolicy,
    /// Transport contract selected for this route.
    pub(super) transport_policy: TransportPolicy,
    /// Codec contract selected for this route.
    pub(super) codec_policy: CodecPolicy,
    /// Physical-time contract selected for this route.
    pub(super) timing_policy: TimingPolicy,
    /// Communication security profile selected for this route.
    pub(super) security_policy: SecurityPolicy,
    /// Dense selected transport implementation capability.
    pub(super) transport_capability: TransportCapabilityIndex,
    /// Dense selected codec implementation capability.
    pub(super) codec_capability: CodecCapabilityIndex,
    /// Dense source Federate.
    pub(super) source: FederateIndex,
    /// Dense target Federate.
    pub(super) target: FederateIndex,
    /// Direct logical or physical delay on this route.
    delay_nanos: u64,
}

impl<B> RtiRouteRecord<B> {
    /// Returns the stored boundary identity without a storage conversion.
    pub const fn boundary_identity(&self) -> &B {
        &self.boundary
    }

    /// Replaces the boundary identity without changing route coordinates or policies.
    pub fn with_boundary<C>(&self, boundary: C) -> RtiRouteRecord<C> {
        RtiRouteRecord {
            boundary,
            flow: self.flow,
            physical_input: self.physical_input,
            physical_output: self.physical_output,
            failure_policy: self.failure_policy,
            transport_policy: self.transport_policy,
            codec_policy: self.codec_policy,
            timing_policy: self.timing_policy,
            security_policy: self.security_policy,
            transport_capability: self.transport_capability,
            codec_capability: self.codec_capability,
            source: self.source,
            target: self.target,
            delay_nanos: self.delay_nanos,
        }
    }

    /// Creates one unchecked route record.
    #[must_use]
    #[allow(clippy::too_many_arguments, reason = "flat immutable image record")]
    pub const fn new(
        boundary: B,
        flow: FlowIndex,
        physical_input: Option<PhysicalBoundaryIndex>,
        physical_output: Option<PhysicalBoundaryIndex>,
        failure_policy: BoundaryFailurePolicy,
        transport_policy: TransportPolicy,
        codec_policy: CodecPolicy,
        timing_policy: TimingPolicy,
        security_policy: SecurityPolicy,
        transport_capability: TransportCapabilityIndex,
        codec_capability: CodecCapabilityIndex,
        source: FederateIndex,
        target: FederateIndex,
        delay_nanos: u64,
    ) -> Self {
        Self {
            boundary,
            flow,
            physical_input,
            physical_output,
            failure_policy,
            transport_policy,
            codec_policy,
            timing_policy,
            security_policy,
            transport_capability,
            codec_capability,
            source,
            target,
            delay_nanos,
        }
    }

    /// Returns the end-to-end flow key in its original image domain.
    #[must_use]
    pub const fn flow(&self) -> FlowIndex {
        self.flow
    }

    /// Returns the optional physical input key in its original image domain.
    #[must_use]
    pub const fn physical_input(&self) -> Option<PhysicalBoundaryIndex> {
        self.physical_input
    }

    /// Returns the optional physical output key in its original image domain.
    #[must_use]
    pub const fn physical_output(&self) -> Option<PhysicalBoundaryIndex> {
        self.physical_output
    }

    /// Returns the selected transport capability key in its original image domain.
    #[must_use]
    pub const fn transport_capability(&self) -> TransportCapabilityIndex {
        self.transport_capability
    }

    /// Returns the selected codec capability key in its original image domain.
    #[must_use]
    pub const fn codec_capability(&self) -> CodecCapabilityIndex {
        self.codec_capability
    }

    /// Returns the dense source Federate.
    #[must_use]
    pub const fn source(&self) -> FederateIndex {
        self.source
    }

    /// Returns the dense target Federate.
    #[must_use]
    pub const fn target(&self) -> FederateIndex {
        self.target
    }

    /// Returns the route delay in nanoseconds.
    #[must_use]
    pub const fn delay_nanos(&self) -> u64 {
        self.delay_nanos
    }
}

impl RtiMemberImage {
    /// Maximum distinct incoming tags retained until this Federate confirms completion.
    ///
    /// The compiler derives this budget from the sum of the Federate's Enclave event capacities.
    /// Equal-tag payloads share one entry; exhausting the budget terminates coordination.
    #[must_use]
    pub const fn in_transit_capacity(&self) -> u32 {
        self.in_transit_capacity
    }

    /// Returns the original packed direct incoming relationship range.
    #[must_use]
    pub const fn direct_incoming_range(&self) -> SliceRange<RtiDependencyImage> {
        self.direct_incoming
    }

    /// Returns the original packed transitive incoming relationship range.
    #[must_use]
    pub const fn transitive_incoming_range(&self) -> SliceRange<RtiDependencyImage> {
        self.transitive_incoming
    }

    /// Returns the original packed affected downstream relationship range.
    #[must_use]
    pub const fn affected_downstream_range(&self) -> SliceRange<FederateIndex> {
        self.affected_downstream
    }

    /// Creates one unchecked member record from flattened table ranges.
    #[must_use]
    pub const fn new(
        recovery: RecoveryPolicy,
        direct_incoming: SliceRange<RtiDependencyImage>,
        transitive_incoming: SliceRange<RtiDependencyImage>,
        affected_downstream: SliceRange<FederateIndex>,
        in_transit_capacity: u32,
    ) -> Self {
        Self {
            recovery,
            in_transit_capacity,
            direct_incoming,
            transitive_incoming,
            affected_downstream,
        }
    }
}

/// Dense immutable coordination image embedded by a central RTI launcher.
///
/// Member table positions are the canonical [`FederateIndex`] values shared with
/// the surrounding compiled deployment. The flattened ranges are produced directly
/// from the already analyzed federation; constructing this image must never rerun
/// reachability, SCC, shortest-path, or equivalent graph analysis.
#[derive(Clone, Debug)]
pub struct RtiImage<'a> {
    /// Per-Federate ranges in canonical dense-key order.
    pub(super) members: TinyMapRef<'a, FederateIndex, RtiMemberImage>,
    /// Packed range backing storage for members' direct and transitive dependencies.
    ///
    /// Entries have no independent identity: [`RtiMemberImage`] owns each relationship set through
    /// its typed ranges into this slice.
    pub(super) dependencies: &'a [RtiDependencyImage],
    /// Packed range backing storage for members' affected-downstream Federate keys.
    ///
    /// Each value is already a typed [`FederateIndex`]; [`RtiMemberImage`] owns each set through
    /// its affected-downstream range rather than through a synthetic per-entry key.
    pub(super) affected_downstream: &'a [FederateIndex],
    /// Concrete directed boundary hops keyed in canonical deployment-wide RTI order.
    pub(super) routes: TinyMapRef<'a, RtiRouteIndex, RtiRouteImage<'a>>,
    /// Distinct end-to-end application identities shared by one or more routes.
    pub(super) flows: IdentityTable<'a, FlowIndex>,
    /// Canonically ordered stable physical input/output identities.
    pub(super) physical_boundaries: IdentityTable<'a, PhysicalBoundaryIndex>,
    /// Canonically ordered transport implementation identities.
    pub(super) transport_capabilities: IdentityTable<'a, TransportCapabilityIndex>,
    /// Canonically ordered codec implementation identities.
    pub(super) codec_capabilities: IdentityTable<'a, CodecCapabilityIndex>,
}

impl PartialEq for RtiImage<'_> {
    fn eq(&self, other: &Self) -> bool {
        macro_rules! views_equal {
            ($($field:ident),+ $(,)?) => {
                true $(&& self.$field.values().eq(other.$field.values()))+
            };
        }
        self.dependencies == other.dependencies
            && self.affected_downstream == other.affected_downstream
            && views_equal!(
                members,
                routes,
                flows,
                physical_boundaries,
                transport_capabilities,
                codec_capabilities
            )
    }
}

impl Eq for RtiImage<'_> {}

/// Generates a lookup from a validated RTI route to its identity text.
macro_rules! route_identity_accessor {
    ($name:ident, $doc:literal, $table:ident, $field:ident) => {
        #[doc = $doc]
        #[must_use]
        pub fn $name(&self, route: RtiRouteIndex) -> &'a str {
            let route = &self.routes[route];
            self.$table
                .get(route.$field)
                .copied()
                .expect("validated RTI identity reference")
        }
    };
}

/// Generates an accessor for the table range that one RTI member owns.
macro_rules! member_slice_accessor {
    ($name:ident, $doc:literal, $field:ident, $values:ident, $item:ty) => {
        #[doc = $doc]
        #[must_use]
        pub fn $name(&self, member: FederateIndex) -> &'a [$item] {
            self.members[member]
                .$field
                .get(self.$values)
                .expect("validated RTI member range")
        }
    };
}

impl<'a> RtiImage<'a> {
    /// Borrows the original members table for structural rendering.
    #[must_use]
    pub const fn members(&self) -> &TinyMapRef<'a, FederateIndex, RtiMemberImage> {
        &self.members
    }

    /// Borrows the original dependencies table for structural rendering.
    #[must_use]
    pub const fn dependencies(&self) -> &'a [RtiDependencyImage] {
        self.dependencies
    }

    /// Borrows the original affected downstream entries table for structural rendering.
    #[must_use]
    pub const fn affected_downstream_entries(&self) -> &'a [FederateIndex] {
        self.affected_downstream
    }

    /// Borrows the original flows table for structural rendering.
    #[must_use]
    pub const fn flows(&self) -> &IdentityTable<'a, FlowIndex> {
        &self.flows
    }

    /// Borrows the original physical boundaries table for structural rendering.
    #[must_use]
    pub const fn physical_boundaries(&self) -> &IdentityTable<'a, PhysicalBoundaryIndex> {
        &self.physical_boundaries
    }

    /// Borrows the original transport capabilities table for structural rendering.
    #[must_use]
    pub const fn transport_capabilities(&self) -> &IdentityTable<'a, TransportCapabilityIndex> {
        &self.transport_capabilities
    }

    /// Borrows the original codec capabilities table for structural rendering.
    #[must_use]
    pub const fn codec_capabilities(&self) -> &IdentityTable<'a, CodecCapabilityIndex> {
        &self.codec_capabilities
    }

    /// Creates an unchecked central RTI image over immutable tables.
    #[must_use]
    #[allow(clippy::too_many_arguments, reason = "flat immutable image schema")]
    pub const fn new(
        members: TinyMapRef<'a, FederateIndex, RtiMemberImage>,
        dependencies: &'a [RtiDependencyImage],
        affected_downstream: &'a [FederateIndex],
        routes: TinyMapRef<'a, RtiRouteIndex, RtiRouteImage<'a>>,
        flows: IdentityTable<'a, FlowIndex>,
        physical_boundaries: IdentityTable<'a, PhysicalBoundaryIndex>,
        transport_capabilities: IdentityTable<'a, TransportCapabilityIndex>,
        codec_capabilities: IdentityTable<'a, CodecCapabilityIndex>,
    ) -> Self {
        Self {
            members,
            dependencies,
            affected_downstream,
            routes,
            flows,
            physical_boundaries,
            transport_capabilities,
            codec_capabilities,
        }
    }

    /// Returns all concrete directed cross-Federate boundary hops in canonical order.
    ///
    /// Multiple returned routes can belong to the same end-to-end flow.
    #[must_use]
    pub const fn routes(&self) -> &TinyMapRef<'a, RtiRouteIndex, RtiRouteImage<'a>> {
        &self.routes
    }

    /// Returns the number of distinct end-to-end flows referenced by all routes.
    ///
    /// This can be smaller than [`Self::routes`]'s length because several routes can share a
    /// flow identity.
    #[must_use]
    pub const fn flow_count(&self) -> usize {
        self.flows.len()
    }

    /// Resolves the stable identity of one concrete boundary hop.
    #[must_use]
    pub fn route_boundary(&self, route: RtiRouteIndex) -> BoundaryId<'a> {
        let route = &self.routes[route];
        route.boundary
    }

    /// Resolves the stable end-to-end application identity grouping this route.
    ///
    /// Other routes can resolve to the same identity.
    #[must_use]
    pub fn route_flow(&self, route: RtiRouteIndex) -> &'a str {
        let route = &self.routes[route];
        self.flows
            .get(route.flow)
            .copied()
            .expect("validated RTI flow identity range")
    }

    /// Resolves the route's optional physical input identity.
    #[must_use]
    pub fn route_physical_input(&self, route: RtiRouteIndex) -> Option<&'a str> {
        let route = &self.routes[route];
        route.physical_input.map(|index| {
            self.physical_boundaries
                .get(index)
                .copied()
                .expect("validated RTI physical-input identity range")
        })
    }

    /// Resolves the route's optional physical output identity.
    #[must_use]
    pub fn route_physical_output(&self, route: RtiRouteIndex) -> Option<&'a str> {
        let route = &self.routes[route];
        route.physical_output.map(|index| {
            self.physical_boundaries
                .get(index)
                .copied()
                .expect("validated RTI physical-output identity range")
        })
    }

    /// Returns one Federate's explicit recovery behavior.
    #[must_use]
    pub fn member_recovery_policy(&self, member: FederateIndex) -> RecoveryPolicy {
        self.members[member].recovery
    }

    /// Returns one route's boundary-failure behavior.
    #[must_use]
    pub fn route_failure_policy(&self, route: RtiRouteIndex) -> BoundaryFailurePolicy {
        self.routes[route].failure_policy
    }

    /// Returns one route's transport contract.
    #[must_use]
    pub fn route_transport_policy(&self, route: RtiRouteIndex) -> TransportPolicy {
        self.routes[route].transport_policy
    }

    /// Returns one route's codec contract.
    #[must_use]
    pub fn route_codec_policy(&self, route: RtiRouteIndex) -> CodecPolicy {
        self.routes[route].codec_policy
    }

    /// Returns one route's physical-time contract.
    #[must_use]
    pub fn route_timing_policy(&self, route: RtiRouteIndex) -> TimingPolicy {
        self.routes[route].timing_policy
    }

    /// Returns one route's communication security profile.
    #[must_use]
    pub fn route_security_policy(&self, route: RtiRouteIndex) -> SecurityPolicy {
        self.routes[route].security_policy
    }
    route_identity_accessor!(
        route_transport_capability,
        "Resolves one route's selected transport implementation capability.",
        transport_capabilities,
        transport_capability
    );
    route_identity_accessor!(
        route_codec_capability,
        "Resolves one route's selected codec implementation capability.",
        codec_capabilities,
        codec_capability
    );

    member_slice_accessor!(
        direct_incoming,
        "Returns direct incoming dependencies for one target Federate.",
        direct_incoming,
        dependencies,
        RtiDependencyImage
    );
    member_slice_accessor!(
        transitive_incoming,
        "Returns transitive incoming dependencies for one target Federate.",
        transitive_incoming,
        dependencies,
        RtiDependencyImage
    );
    member_slice_accessor!(
        affected_downstream,
        "Returns Federates affected by loss or progress of one source Federate.",
        affected_downstream,
        affected_downstream,
        FederateIndex
    );
}
