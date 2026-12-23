/// Shared compiler-issued identity for this immutable test deployment.
const IDENTITY: CoordinationIdentity = CoordinationIdentity::new([7; 32]);
/// Stable names in the same canonical order as the Federate and RTI member tables.
static MEMBER_NAMES: [&str; 2] = ["a-source", "b-sink"];
/// Authoritative federation membership for the fixture.
static MEMBERS: [FederateIndex; 2] = [FederateIndex::new(0), FederateIndex::new(1)];
/// Direct and transitive dependency ranges from the canonical fixture analysis.
static DEPENDENCIES: [RtiDependencyImage; 2] =
    [RtiDependencyImage::new(FederateIndex::new(0), 1_000_000); 2];
/// Packed member-owned relationship ranges; no secondary graph analysis.
static RTI_MEMBERS: [RtiMemberImage; 2] = [
    RtiMemberImage::new(
        RecoveryPolicy::FailStop,
        SliceRange::new(0, 0),
        SliceRange::new(0, 0),
        SliceRange::new(0, 1),
        32,
    ),
    RtiMemberImage::new(
        RecoveryPolicy::FailStop,
        SliceRange::new(0, 1),
        SliceRange::new(1, 1),
        SliceRange::new(1, 0),
        32,
    ),
];
/// Immutable concrete route selected by the compiled boundary identity.
static RTI_ROUTES: [RtiRouteImage; 1] = [RtiRouteImage::new(
    BoundaryId::new("pipe"),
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
    FederateIndex::new(0),
    FederateIndex::new(1),
    1_000_000,
)];
const RTI_IMAGE: RtiImage = RtiImage::new(
    TinyMapRef::from_slice(&RTI_MEMBERS),
    &DEPENDENCIES,
    &[FederateIndex::new(1)],
    TinyMapRef::from_slice(&RTI_ROUTES),
    TinyMapRef::from_slice(&["flow"]),
    TinyMapRef::from_slice(&[]),
    TinyMapRef::from_slice(&["test-ordered"]),
    TinyMapRef::from_slice(&["u32-le"]),
);
/// Starts a pure RTI without a transport for protocol-boundary assertions.
fn admitted_rti() -> CompiledRti<'static> {
    let mut rti = CompiledRti::from_image(
        RtiImageView::new(RTI_IMAGE, IdentityTable::from_slice(&MEMBER_NAMES)).unwrap(),
        IDENTITY,
    )
    .unwrap();
    for member in MEMBERS {
        rti.handle(member, RtiRequest::Hello { identity: IDENTITY });
    }
    rti
}
