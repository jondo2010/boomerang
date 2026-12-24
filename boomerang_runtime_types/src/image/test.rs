//! Borrowed image representation and validation contracts.
use super::test_support::*;
use super::*;
use std::vec::Vec;
use tinymap::{IndexSpan, SliceRange};

macro_rules! federate_view_error_parity {
    ($federate:expr, $enclaves:expr) => {{
        const ERROR: ImageValidationError<'static> =
            match FederateImageView::new($federate, $enclaves) {
                Ok(_) => panic!("invalid Federate view accepted"),
                Err(error) => error,
            };
        assert_eq!(
            FederateImageView::new($federate, $enclaves).unwrap_err(),
            ERROR
        );
        ERROR
    }};
}

#[test]
fn slice_ranges_address_their_packed_backing_slice() {
    let values = [10, 20, 30];

    assert_eq!(SliceRange::new(1, 2).get(&values), Some(&values[1..3]));
}

#[test]
fn image_rows_borrow_utf8_identities_directly() {
    let federate = FederateImage::new(
        FederateId::new("fédérate"),
        TargetId::new("aarch64-unknown-none"),
        RuntimeBackendId::new("static"),
        IndexSpan::new(0, 0),
    );
    let boundary = BoundaryId::new("network/in");
    let route = RouteImage::new(
        boundary,
        PortIndex::new(0),
        RouteDirection::Inbound,
        TimingDomain::Logical,
        0,
    );
    let edge = FederationEdgeImage::new(boundary, FederateIndex::new(0), FederateIndex::new(1), 0);
    let binding =
        RequiredBindingImage::new(BindingSlotId::new("reaction/main"), BindingKind::Reaction);

    assert_eq!(federate.id().as_str(), "fédérate");
    assert_eq!(federate.target().as_str(), "aarch64-unknown-none");
    assert_eq!(federate.runtime().as_str(), "static");
    assert_eq!(route.boundary(), boundary);
    assert_eq!(edge.boundary(), boundary);
    assert_eq!(binding.id().as_str(), "reaction/main");
}

#[test]
fn const_and_dynamic_identity_validation_preserve_unicode_semantics() {
    assert_eq!(
        VALIDATED_NON_ASCII_IMAGE.enclave_id().as_str(),
        "plänt/控制"
    );
    assert!(EnclaveImageView::new(NON_ASCII_IMAGE).is_ok());

    for (constant, image, rejected) in [
        (
            &UNICODE_WHITESPACE_ERROR,
            &UNICODE_WHITESPACE_IMAGE,
            "\u{2003}plant/control",
        ),
        (
            &UNICODE_CONTROL_ERROR,
            &UNICODE_CONTROL_IMAGE,
            "plant/control\u{80}",
        ),
    ] {
        assert!(matches!(
            constant,
            ImageValidationError::InvalidStableId {
                kind: "enclave",
                index: 0,
                id,
            } if *id == rejected
        ));
        assert!(matches!(
            EnclaveImageView::new(image.clone()),
            Err(ImageValidationError::InvalidStableId {
                kind: "enclave",
                index: 0,
                id,
            }) if id == rejected
        ));
    }

    for (error, kind, rejected) in [
        (
            federate_view_error_parity!(
                federate_image(
                    "\u{2003}host",
                    "aarch64-unknown-none",
                    "static",
                    IndexSpan::new(0, 0)
                ),
                &EMPTY_ENCLAVE_IMAGES
            ),
            "federate",
            "\u{2003}host",
        ),
        (
            federate_view_error_parity!(
                federate_image(
                    "host",
                    "aarch64-unknown-none",
                    "static\u{80}",
                    IndexSpan::new(0, 0)
                ),
                &EMPTY_ENCLAVE_IMAGES
            ),
            "runtime",
            "static\u{80}",
        ),
    ] {
        assert!(matches!(
            error,
            ImageValidationError::InvalidStableId {
                kind: actual_kind,
                index: 0,
                id,
            } if actual_kind == kind && id == rejected
        ));
    }
}

#[test]
fn federate_view_const_and_runtime_validation_have_identical_boundaries() {
    const CHECKED: FederateImageView<'static> = match FederateImageView::new(
        federate_image("höst", "target", "runtime", IndexSpan::new(7, 2)),
        &CHECKED_ENCLAVE_IMAGES,
    ) {
        Ok(view) => view,
        Err(_) => panic!("valid Federate view rejected"),
    };
    const EMPTY_BOUNDARY: FederateImageView<'static> = match FederateImageView::new(
        federate_image(
            "host",
            "target",
            "runtime",
            IndexSpan::new(<EnclaveIndex as tinymap::Key>::MAX_LEN, 0),
        ),
        &EMPTY_ENCLAVE_IMAGES,
    ) {
        Ok(view) => view,
        Err(_) => panic!("empty key-boundary span rejected"),
    };

    assert_eq!(CHECKED.id().as_str(), "höst");
    assert_eq!(CHECKED.enclaves(), IndexSpan::new(7, 2));
    assert_eq!(
        CHECKED
            .enclave_views()
            .map(|view| view.enclave_id().as_str())
            .collect::<Vec<_>>(),
        ["plant/control", "plant/otherx"]
    );
    assert_eq!(EMPTY_BOUNDARY.enclave_views().len(), 0);

    let reversed = federate_view_error_parity!(
        federate_image("host", "target", "runtime", IndexSpan::new(7, 2)),
        &REVERSED_ENCLAVE_IMAGES
    );
    assert!(matches!(
        reversed,
        ImageValidationError::StableIdsNotSorted {
            kind: "enclave",
            index: 8,
            id: "plant/control",
        }
    ));
    let duplicate = federate_view_error_parity!(
        federate_image("host", "target", "runtime", IndexSpan::new(7, 2)),
        &DUPLICATE_ENCLAVE_IMAGES
    );
    assert!(matches!(
        duplicate,
        ImageValidationError::DuplicateStableId {
            kind: "enclave",
            index: 8,
            id: "plant/control",
        }
    ));
    let duplicate_route_half = federate_view_error_parity!(
        federate_image("host", "target", "runtime", IndexSpan::new(7, 2)),
        &DUPLICATE_ROUTE_HALF_ENCLAVE_IMAGES
    );
    assert!(matches!(
        duplicate_route_half,
        ImageValidationError::DuplicateRouteHalf {
            boundary: "network/in",
            direction: RouteDirection::Inbound,
        }
    ));
    let mismatched_route_pair = federate_view_error_parity!(
        federate_image("host", "target", "runtime", IndexSpan::new(7, 2)),
        &MISMATCHED_ROUTE_PAIR_ENCLAVE_IMAGES
    );
    assert!(matches!(
        mismatched_route_pair,
        ImageValidationError::RoutePairMismatch {
            boundary: "network/in",
            field: "timing_domain",
        }
    ));
    let mismatched_route_delay = federate_view_error_parity!(
        federate_image("host", "target", "runtime", IndexSpan::new(7, 2)),
        &MISMATCHED_ROUTE_DELAY_ENCLAVE_IMAGES
    );
    assert!(matches!(
        mismatched_route_delay,
        ImageValidationError::RoutePairMismatch {
            boundary: "network/in",
            field: "delay_nanos",
        }
    ));
    let cardinality = federate_view_error_parity!(
        federate_image("host", "target", "runtime", IndexSpan::new(7, 1)),
        &CHECKED_ENCLAVE_IMAGES
    );
    assert!(matches!(
        cardinality,
        ImageValidationError::OwnershipMismatch {
            table: "federate",
            index: 0,
            field: "enclaves",
        }
    ));
    let nested = federate_view_error_parity!(
        federate_image("host", "target", "runtime", IndexSpan::new(7, 1)),
        &STRUCTURALLY_INVALID_ENCLAVE_IMAGES
    );
    assert!(matches!(
        nested,
        ImageValidationError::ReferenceOutOfBounds {
            table: "image",
            index: 0,
            field: "root_reactor",
            target: "reactors",
            referenced: 0,
        }
    ));
    for error in [
        federate_view_error_parity!(
            federate_image("host", "target", "runtime", IndexSpan::new(usize::MAX, 2)),
            &CHECKED_ENCLAVE_IMAGES
        ),
        federate_view_error_parity!(
            federate_image(
                "host",
                "target",
                "runtime",
                IndexSpan::new(<EnclaveIndex as tinymap::Key>::MAX_LEN, 2)
            ),
            &CHECKED_ENCLAVE_IMAGES
        ),
    ] {
        assert!(matches!(
            error,
            ImageValidationError::RangeOutOfBounds {
                table: "federate",
                index: 0,
                field: "enclaves",
                target: "Enclave key domain",
                ..
            }
        ));
    }
}

#[test]
fn checked_views_reject_invalid_stable_identities() {
    let enclaves = [IMAGE];
    let invalid_federate = federate_image(" invalid", "target", "runtime", IndexSpan::new(0, 1));
    assert!(matches!(
        FederateImageView::new(invalid_federate, &enclaves),
        Err(ImageValidationError::InvalidStableId {
            kind: "federate",
            index: 0,
            id: " invalid",
        })
    ));

    let invalid_enclave = EnclaveImage {
        enclave_id: EnclaveId::new(" invalid"),
        ..IMAGE
    };
    assert!(matches!(
        EnclaveImageView::new(invalid_enclave),
        Err(ImageValidationError::InvalidStableId {
            kind: "enclave",
            index: 0,
            id: " invalid",
        })
    ));
}

#[test]
fn static_scheduler_image_exposes_borrowed_typed_tables() {
    assert_eq!(
        IMAGE.reactors[ReactorIndex::new(0)].root_scope(),
        ScopeIndex::new(0)
    );
    assert_eq!(
        COMPILED.federates[FederateIndex::new(0)].enclaves(),
        IndexSpan::new(0, 2)
    );

    let view = VALIDATED_IMAGE;

    assert_eq!(view.enclave_id().as_str(), "plant/control");
    assert_eq!(view.reactors().len(), 2);
    assert_eq!(
        view.reactors()[ReactorIndex::new(1)].bank(),
        Some(BankInfoImage::new(1, 2))
    );
    assert_eq!(view.actions().len(), 1);
    assert_eq!(
        view.actions()[ActionIndex::new(0)].binding(),
        Some(BindingSlotIndex::new(5))
    );
    assert_eq!(
        view.ports()[PortIndex::new(0)].binding(),
        BindingSlotIndex::new(4)
    );
    assert_eq!(
        view.actions()[ActionIndex::new(0)].timing(),
        &ActionTiming::Standard {
            domain: TimingDomain::Logical,
            min_delay_nanos: 7,
        }
    );
    assert_eq!(view.ports().len(), 2);
    assert_eq!(
        view.reactions()[ReactionIndex::new(1)].dependency_level(),
        1
    );
    assert_eq!(
        view.reactions()[ReactionIndex::new(1)].binding(),
        BindingSlotIndex::new(1)
    );
    assert_eq!(
        view.action_triggers(ActionIndex::new(0)),
        &[
            LevelReactionImage::new(0, ReactionIndex::new(0)),
            LevelReactionImage::new(1, ReactionIndex::new(1)),
        ]
    );
    assert_eq!(
        view.route_boundary_id(RouteIndex::new(0)).as_str(),
        "network/in"
    );
    assert_eq!(
        view.routes()[RouteIndex::new(0)].timing_domain(),
        TimingDomain::Physical
    );
    assert_eq!(view.shutdown_actions(), &SHUTDOWN_ACTIONS);
    assert_eq!(
        view.required_binding_id(BindingSlotIndex::new(2)).as_str(),
        "state/r0"
    );
    assert_eq!(view.storage_bounds().event_capacity(), 8);
}

#[test]
fn storage_bounds_preserve_slots_queues_and_byte_limits() {
    let bounds = StorageBounds::new(2, 4, 8, 16, 32, 64);

    assert_eq!(bounds.state_slots(), 2);
    assert_eq!(bounds.action_slots(), 4);
    assert_eq!(bounds.event_capacity(), 8);
    assert_eq!(bounds.payload_bytes(), 16);
    assert_eq!(bounds.state_bytes(), 32);
    assert_eq!(bounds.scratch_bytes(), 64);
}

#[test]
fn compiled_views_outlive_local_descriptors() {
    let enclave = {
        let image = IMAGE;
        EnclaveImageView::new(image).unwrap()
    };
    let (federate, members) = {
        let view = {
            let image = COMPILED;
            CompiledDeploymentView::new(image).unwrap()
        };
        (view.federate(FederateIndex::new(0)), view.federates())
    };
    assert_eq!(members.len(), 1);
    assert_eq!(members[FederateIndex::new(0)].id(), federate.id());
    assert_eq!(federate.id().as_str(), "host");
    assert_eq!(federate.enclaves(), IndexSpan::new(0, 2));
    assert_eq!(federate.enclave_views().count(), 2);
    assert_eq!(enclave.enclave_id().as_str(), "plant/control");
}

#[test]
fn compiled_view_enforces_coordination_cardinality() {
    let member = RtiMemberImage::new(
        RecoveryPolicy::FailStop,
        SliceRange::new(0, 0),
        SliceRange::new(0, 0),
        SliceRange::new(0, 0),
        32,
    );
    let one = [member];
    let image = CompiledDeploymentImage {
        coordination: CoordinationProjection::CentralRti(rti_fixture(&one, &[], &[], &[])),
        ..COMPILED
    };
    assert!(matches!(
        CompiledDeploymentView::new(image),
        Err(ImageValidationError::OwnershipMismatch {
            table: "coordination",
            index: 0,
            field: "kind"
        })
    ));

    let federates = [
        {
            let [federate] = FEDERATES;
            federate
        },
        federate_image(
            "z",
            FEDERATES[0].target().as_str(),
            FEDERATES[0].runtime().as_str(),
            IndexSpan::new(2, 0),
        ),
    ];
    let federation_members = [FederateIndex::new(0), FederateIndex::new(1)];
    let image = CompiledDeploymentImage {
        federation: GlobalFederationImage::new(&federation_members, &[]),
        federates: TinyMapRef::from_slice(&federates),
        coordination: CoordinationProjection::Local,
        ..COMPILED
    };
    assert!(matches!(
        CompiledDeploymentView::new(image),
        Err(ImageValidationError::OwnershipMismatch {
            table: "coordination",
            index: 0,
            field: "kind"
        })
    ));
}

#[test]
fn compiled_view_requires_rti_routes_to_match_the_authoritative_federation() {
    let members = [RtiMemberImage::new(
        RecoveryPolicy::FailStop,
        SliceRange::new(0, 0),
        SliceRange::new(0, 0),
        SliceRange::new(0, 0),
        32,
    )];
    let edges = [FederationEdgeImage::new(
        BoundaryId::new("host"),
        FederateIndex::new(0),
        FederateIndex::new(0),
        0,
    )];
    let routes = [RtiRouteImage::new(
        BoundaryId::new("x"),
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
        FederateIndex::new(0),
        0,
    )];
    let image = CompiledDeploymentImage {
        federation: GlobalFederationImage::new(&FEDERATION_MEMBERS, &edges),
        coordination: CoordinationProjection::CentralRti(rti_fixture(
            &members,
            &[],
            &routes,
            &RTI_IDENTITIES,
        )),
        ..COMPILED
    };
    assert!(matches!(
        CompiledDeploymentView::new(image),
        Err(ImageValidationError::OwnershipMismatch {
            table: "coordination.rti.routes",
            index: 0,
            field: "federation"
        })
    ));
}

#[test]
fn standalone_rti_view_validates_coordination_without_enclave_images() {
    let members = [RtiMemberImage::new(
        RecoveryPolicy::FailStop,
        SliceRange::new(0, 1),
        SliceRange::new(1, 0),
        SliceRange::new(0, 0),
        32,
    )];
    let dependencies = [RtiDependencyImage::new(FederateIndex::new(0), 42)];
    let image = rti_fixture(&members, &dependencies, &[], &[]);
    let identities = IdentityTable::from_slice(&["standalone"]);
    let view = RtiImageView::new(image.clone(), identities).unwrap();
    assert_eq!(
        view.member_identity(FederateIndex::new(0))
            .unwrap()
            .as_str(),
        "standalone"
    );
    assert!(view.member_identity(FederateIndex::new(1)).is_none());
    assert_eq!(
        view.image().direct_incoming(FederateIndex::new(0))[0].delay_nanos(),
        42
    );
    assert_eq!(view.members().len(), 1);
    assert!(RtiImageView::new(image.clone(), IdentityTable::from_slice(&[])).is_err());
    assert!(RtiImageView::new(image, IdentityTable::from_slice(&[""])).is_err());

    let missing_dependencies = rti_fixture(&members, &[], &[], &[]);
    assert!(RtiImageView::new(missing_dependencies, identities).is_err());
    let invalid_routes = [RtiRouteImage::new(
        BoundaryId::new("route"),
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
        0,
    )];
    let invalid_route_image = rti_fixture(&members, &dependencies, &invalid_routes, &["flow"]);
    assert!(matches!(
        RtiImageView::new(invalid_route_image, identities),
        Err(ImageValidationError::ReferenceOutOfBounds {
            table: "coordination.rti.routes",
            field: "target",
            referenced: 1,
            ..
        })
    ));

    let invalid_dependencies = [RtiDependencyImage::new(FederateIndex::new(1), 42)];
    let invalid = rti_fixture(&members, &invalid_dependencies, &[], &[]);
    assert!(matches!(
        RtiImageView::new(invalid, identities),
        Err(ImageValidationError::ReferenceOutOfBounds {
            table: "coordination.rti.dependencies",
            referenced: 1,
            ..
        })
    ));
}

#[test]
fn compiled_view_rejects_invalid_central_rti_dense_references() {
    let flows = [];
    let member = RtiMemberImage::new(
        RecoveryPolicy::FailStop,
        SliceRange::new(0, 0),
        SliceRange::new(0, 0),
        SliceRange::new(0, 0),
        32,
    );
    let members = [member];
    let routes = [RtiRouteImage::new(
        BoundaryId::new("federation-route"),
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
        FederateIndex::new(0),
        0,
    )];
    let image = CompiledDeploymentImage {
        coordination: CoordinationProjection::CentralRti(rti_fixture(
            &members,
            &[],
            &routes,
            &flows,
        )),
        ..COMPILED
    };
    assert!(matches!(
        CompiledDeploymentView::new(image),
        Err(ImageValidationError::ReferenceOutOfBounds {
            table: "coordination.rti.routes",
            index: 0,
            field: "flow",
            target: "coordination.rti.flows",
            referenced: 0
        })
    ));

    let ranged_members = [RtiMemberImage::new(
        RecoveryPolicy::FailStop,
        SliceRange::new(0, 1),
        SliceRange::new(0, 0),
        SliceRange::new(0, 0),
        32,
    )];
    let image = CompiledDeploymentImage {
        coordination: CoordinationProjection::CentralRti(rti_fixture(
            &ranged_members,
            &[],
            &[],
            &flows,
        )),
        ..COMPILED
    };
    assert!(matches!(
        CompiledDeploymentView::new(image),
        Err(ImageValidationError::RangeOutOfBounds {
            table: "coordination.rti.members",
            index: 0,
            field: "direct_incoming",
            target: "coordination.rti.dependencies",
            start: 0,
            len: 1
        })
    ));

    let dependencies = [RtiDependencyImage::new(FederateIndex::new(0), 0)];
    let image = CompiledDeploymentImage {
        coordination: CoordinationProjection::CentralRti(rti_fixture(
            &members,
            &dependencies,
            &[],
            &flows,
        )),
        ..COMPILED
    };
    assert!(matches!(
        CompiledDeploymentView::new(image),
        Err(ImageValidationError::OwnershipMismatch {
            table: "coordination.rti",
            index: 0,
            field: "dependencies"
        })
    ));
}

#[test]
fn compiled_view_requires_matching_deployment_wide_route_halves() {
    let missing_enclaves = [
        IMAGE,
        EnclaveImage {
            routes: TinyMapRef::from_slice(&EMPTY_ROUTES),
            ..SECOND_IMAGE
        },
    ];
    let missing_image = CompiledDeploymentImage {
        enclaves: TinyMapRef::from_slice(&missing_enclaves),
        ..COMPILED
    };
    assert!(matches!(
        CompiledDeploymentView::new(missing_image).unwrap_err(),
        ImageValidationError::UnpairedRoute {
            boundary: "network/in",
            direction: RouteDirection::Inbound,
        }
    ));

    let wrong_domain = [route_image(
        "network/in",
        PortIndex::new(1),
        RouteDirection::Outbound,
        TimingDomain::Logical,
        10,
    )];
    let mismatched_enclaves = [
        IMAGE,
        EnclaveImage {
            routes: TinyMapRef::from_slice(&wrong_domain),
            ..SECOND_IMAGE
        },
    ];
    let mismatched_image = CompiledDeploymentImage {
        enclaves: TinyMapRef::from_slice(&mismatched_enclaves),
        ..COMPILED
    };
    assert!(matches!(
        CompiledDeploymentView::new(mismatched_image).unwrap_err(),
        ImageValidationError::RoutePairMismatch {
            boundary: "network/in",
            field: "timing_domain",
        }
    ));

    let wrong_delay = [route_image(
        "network/in",
        PortIndex::new(1),
        RouteDirection::Outbound,
        TimingDomain::Physical,
        11,
    )];
    let delayed_enclaves = [
        IMAGE,
        EnclaveImage {
            routes: TinyMapRef::from_slice(&wrong_delay),
            ..SECOND_IMAGE
        },
    ];
    let delayed_image = CompiledDeploymentImage {
        enclaves: TinyMapRef::from_slice(&delayed_enclaves),
        ..COMPILED
    };
    assert!(matches!(
        CompiledDeploymentView::new(delayed_image).unwrap_err(),
        ImageValidationError::RoutePairMismatch {
            boundary: "network/in",
            field: "delay_nanos",
        }
    ));

    let duplicate_federates = [federate_image(
        "host",
        "aarch64-unknown-linux-gnu",
        "hosted",
        IndexSpan::new(0, 3),
    )];
    let duplicate_enclaves = [
        EnclaveImage {
            enclave_id: EnclaveId::new("plant/another"),
            ..IMAGE
        },
        IMAGE,
        SECOND_IMAGE,
    ];
    let duplicate_image = CompiledDeploymentImage {
        federates: TinyMapRef::from_slice(&duplicate_federates),
        enclaves: TinyMapRef::from_slice(&duplicate_enclaves),
        ..COMPILED
    };
    assert!(matches!(
        CompiledDeploymentView::new(duplicate_image).unwrap_err(),
        ImageValidationError::DuplicateRouteHalf {
            boundary: "network/in",
            direction: RouteDirection::Inbound,
        }
    ));
}

#[test]
fn compiled_view_orders_enclaves_within_each_federate() {
    let federates = [
        federate_image("alpha", "target", "runtime", IndexSpan::new(0, 2)),
        federate_image("beta", "target", "runtime", IndexSpan::new(2, 2)),
    ];
    let enclaves = [
        EnclaveImage {
            enclave_id: EnclaveId::new("zzzza/control"),
            routes: TinyMapRef::from_slice(&EMPTY_ROUTES),
            ..IMAGE
        },
        EnclaveImage {
            enclave_id: EnclaveId::new("zzzzb/control"),
            routes: TinyMapRef::from_slice(&EMPTY_ROUTES),
            ..IMAGE
        },
        EnclaveImage {
            enclave_id: EnclaveId::new("aaaaa/control"),
            routes: TinyMapRef::from_slice(&EMPTY_ROUTES),
            ..IMAGE
        },
        EnclaveImage {
            enclave_id: EnclaveId::new("aaaab/control"),
            routes: TinyMapRef::from_slice(&EMPTY_ROUTES),
            ..IMAGE
        },
    ];
    let members = [FederateIndex::new(0), FederateIndex::new(1)];
    let rti_member_image = RtiMemberImage::new(
        RecoveryPolicy::FailStop,
        SliceRange::new(0, 0),
        SliceRange::new(0, 0),
        SliceRange::new(0, 0),
        32,
    );
    let rti_members = [rti_member_image.clone(), rti_member_image];
    let image = CompiledDeploymentImage {
        federation: GlobalFederationImage::new(&members, &[]),
        federates: TinyMapRef::from_slice(&federates),
        enclaves: TinyMapRef::from_slice(&enclaves),
        coordination: CoordinationProjection::CentralRti(rti_fixture(&rti_members, &[], &[], &[])),
    };

    let second_enclaves = {
        let second = {
            let view = CompiledDeploymentView::new(image).unwrap();
            view.federate(FederateIndex::new(1))
        };
        assert_eq!(second.enclaves(), IndexSpan::new(2, 2));
        second.enclave_views()
    };
    let second_ids = second_enclaves
        .map(|enclave| enclave.enclave_id().as_str())
        .collect::<Vec<_>>();
    assert_eq!(second_ids, ["aaaaa/control", "aaaab/control"]);
}

#[test]
fn compiled_view_rejects_a_federate_enclave_range_outside_the_root_table() {
    let federates = [federate_image(
        "host",
        "aarch64-unknown-linux-gnu",
        "hosted",
        IndexSpan::new(0, 3),
    )];
    let image = CompiledDeploymentImage {
        federates: TinyMapRef::from_slice(&federates),
        ..COMPILED
    };

    assert!(matches!(
        CompiledDeploymentView::new(image),
        Err(ImageValidationError::RangeOutOfBounds {
            table: "federates",
            index: 0,
            field: "enclaves",
            ..
        })
    ));
}

#[test]
fn action_timing_preserves_standard_timer_and_shutdown_semantics() {
    let cases = [
        ActionTiming::Standard {
            domain: TimingDomain::Physical,
            min_delay_nanos: 19,
        },
        ActionTiming::Timer {
            period_nanos: Some(23),
        },
        ActionTiming::Shutdown,
    ];

    for timing in cases {
        let binding =
            matches!(timing, ActionTiming::Standard { .. }).then_some(BindingSlotIndex::new(5));
        let actions = [ActionImage::new(
            ScopeIndex::new(1),
            ActionSlotIndex::new(0),
            timing,
            SliceRange::new(0, 2),
            binding,
        )];
        let image = EnclaveImage {
            actions: TinyMapRef::from_slice(&actions),
            ..IMAGE
        };
        let view = EnclaveImageView::new(image).unwrap();
        assert!(core::ptr::eq(
            view.actions()[ActionIndex::new(0)].timing(),
            actions[0].timing()
        ));
        assert_eq!(view.actions()[ActionIndex::new(0)].binding(), binding);
    }
}

#[test]
fn invalid_cross_references_and_ranges_report_the_source_location() {
    let bad_reactions = [ReactionImage::new(
        ReactorIndex::new(9),
        ScopeIndex::new(1),
        0,
        BindingSlotIndex::new(0),
        RANGE_0_0,
        RANGE_0_0,
        SliceRange::new(0, 0),
        SliceRange::new(0, 0),
    )];
    let bad_actions = [ActionImage::new(
        ScopeIndex::new(1),
        ActionSlotIndex::new(0),
        ActionTiming::Standard {
            domain: TimingDomain::Logical,
            min_delay_nanos: 7,
        },
        SliceRange::new(4, 1),
        Some(BindingSlotIndex::new(5)),
    )];
    let cases = [
        (
            "primary cross-reference",
            EnclaveImage {
                reactions: TinyMapRef::from_slice(&bad_reactions),
                ..IMAGE
            },
            ImageValidationError::ReferenceOutOfBounds {
                table: "reactions",
                index: 0,
                field: "reactor",
                target: "reactors",
                referenced: 9,
            },
        ),
        (
            "flattened range",
            EnclaveImage {
                actions: TinyMapRef::from_slice(&bad_actions),
                ..IMAGE
            },
            ImageValidationError::RangeOutOfBounds {
                table: "actions",
                index: 0,
                field: "triggers",
                target: "reaction_triggers",
                start: 4,
                len: 1,
            },
        ),
    ];

    for (name, image, expected) in cases {
        assert_eq!(
            EnclaveImageView::new(image).unwrap_err(),
            expected,
            "{name}"
        );
    }
}

#[test]
fn cyclic_scope_parents_are_rejected_before_execution() {
    let [_, middle_scope, last_scope] = SCOPES;
    let scopes = [
        ScopeImage::new(
            Some(ScopeIndex::new(0)),
            ReactorIndex::new(0),
            None,
            SliceRange::new(0, 2),
            SliceRange::new(0, 1),
            SliceRange::new(0, 1),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
        ),
        middle_scope,
        last_scope,
    ];
    let image = EnclaveImage {
        scopes: TinyMapRef::from_slice(&scopes),
        ..IMAGE
    };

    let error = EnclaveImageView::new(image).expect_err("scope cycle must be rejected");

    assert_eq!(error, ImageValidationError::ScopeParentCycle { scope: 0 });
}

#[test]
fn invalid_trigger_order_and_duplicates_report_the_flattened_entry() {
    let unsorted = [
        LevelReactionImage::new(1, ReactionIndex::new(1)),
        LevelReactionImage::new(0, ReactionIndex::new(0)),
        REACTION_TRIGGERS[2],
        REACTION_TRIGGERS[3],
    ];
    let duplicate = [
        LevelReactionImage::new(0, ReactionIndex::new(0)),
        LevelReactionImage::new(0, ReactionIndex::new(0)),
        REACTION_TRIGGERS[2],
        REACTION_TRIGGERS[3],
    ];
    let cases = [
        (
            "unsorted",
            &unsorted[..],
            ImageValidationError::EntriesNotSorted {
                table: "reaction_triggers",
                index: 1,
            },
        ),
        (
            "duplicate",
            &duplicate[..],
            ImageValidationError::DuplicateEntry {
                table: "reaction_triggers",
                index: 1,
            },
        ),
    ];

    for (name, triggers, expected) in cases {
        let image = EnclaveImage {
            reaction_triggers: triggers,
            ..IMAGE
        };
        assert_eq!(
            EnclaveImageView::new(image).unwrap_err(),
            expected,
            "{name}"
        );
    }
}

#[test]
fn invalid_ownership_identity_and_storage_report_specific_errors() {
    let bad_modes = [ModeImage::new(ReactorIndex::new(1), ScopeIndex::new(1))];
    let [first_reaction, second_reaction] = REACTIONS;
    let bad_mode_effect_reactions = [
        first_reaction,
        second_reaction.with_mode_effect(ModeEffectImage {
            target: ModeIndex::new(0),
            transition: TransitionKind::Reset,
        }),
    ];
    let invalid_routes = [route_image(
        " boundary",
        PortIndex::new(1),
        RouteDirection::Inbound,
        TimingDomain::Logical,
        0,
    )];
    let unsorted_routes = [
        route_image(
            "z",
            PortIndex::new(0),
            RouteDirection::Outbound,
            TimingDomain::Logical,
            0,
        ),
        route_image(
            "a",
            PortIndex::new(1),
            RouteDirection::Inbound,
            TimingDomain::Logical,
            0,
        ),
    ];
    let duplicate_bindings = [
        binding_image("same", BindingKind::Reaction),
        binding_image("same", BindingKind::Reaction),
        binding_image("state/r0", BindingKind::StateInitializer),
        binding_image("state/r1", BindingKind::StateInitializer),
        binding_image("tate/r0", BindingKind::Port),
        binding_image("trol", BindingKind::Action),
    ];
    let [_, second_reactor] = REACTORS;
    let invalid_bank_reactors = [
        ReactorImage::new(
            BindingSlotIndex::new(2),
            StateSlotIndex::new(0),
            ScopeIndex::new(0),
            IndexSpan::new(0, 1),
            Some(ModeIndex::new(0)),
            Some(BankInfoImage::new(2, 2)),
        ),
        second_reactor,
    ];
    let cases = [
        (
            "ownership",
            EnclaveImage {
                modes: TinyMapRef::from_slice(&bad_modes),
                ..IMAGE
            },
            ImageValidationError::OwnershipMismatch {
                table: "modes",
                index: 0,
                field: "scope.reactor",
            },
        ),
        (
            "mode effect ownership",
            EnclaveImage {
                reactions: TinyMapRef::from_slice(&bad_mode_effect_reactions),
                ..IMAGE
            },
            ImageValidationError::OwnershipMismatch {
                table: "reactions",
                index: 1,
                field: "mode_effect.target.reactor",
            },
        ),
        (
            "invalid boundary",
            EnclaveImage {
                routes: TinyMapRef::from_slice(&invalid_routes),
                ..IMAGE
            },
            ImageValidationError::InvalidStableId {
                kind: "boundary",
                index: 0,
                id: " boundary",
            },
        ),
        (
            "unsorted boundary",
            EnclaveImage {
                routes: TinyMapRef::from_slice(&unsorted_routes),
                ..IMAGE
            },
            ImageValidationError::StableIdsNotSorted {
                kind: "boundary",
                index: 1,
                id: "a",
            },
        ),
        (
            "duplicate binding",
            EnclaveImage {
                required_bindings: TinyMapRef::from_slice(&duplicate_bindings),
                ..IMAGE
            },
            ImageValidationError::DuplicateStableId {
                kind: "binding",
                index: 1,
                id: "same",
            },
        ),
        (
            "invalid bank",
            EnclaveImage {
                reactors: TinyMapRef::from_slice(&invalid_bank_reactors),
                ..IMAGE
            },
            ImageValidationError::InvalidBankInfo {
                reactor: 0,
                index: 2,
                total: 2,
            },
        ),
        (
            "state storage bound",
            EnclaveImage {
                storage_bounds: &StorageBounds::new(1, 1, 8, 0, 0, 4),
                ..IMAGE
            },
            ImageValidationError::StorageBoundExceeded {
                table: "reactors",
                index: 1,
                kind: "state slots",
                slot: 1,
                bound: 1,
            },
        ),
    ];

    for (name, image, expected) in cases {
        assert_eq!(
            EnclaveImageView::new(image).unwrap_err(),
            expected,
            "{name}"
        );
    }
}

#[test]
fn enclave_image_requires_a_root_reactor() {
    let image = EnclaveImage {
        enclave_id: EnclaveId::new("rootless"),
        reactors: TinyMapRef::from_slice(&[]),
        actions: TinyMapRef::from_slice(&[]),
        ports: TinyMapRef::from_slice(&[]),
        reactions: TinyMapRef::from_slice(&[]),
        modes: TinyMapRef::from_slice(&[]),
        scopes: TinyMapRef::from_slice(&[]),
        reaction_triggers: &[],
        reaction_use_ports: &[],
        reaction_effect_ports: &[],
        reaction_actions: &[],
        reaction_modes: &[],
        scope_descendants: &[],
        scope_logical_actions: &[],
        scope_timer_startups: &[],
        scope_reset_reactions: &[],
        scope_startup_reactions: &[],
        scope_shutdown_reactions: &[],
        startup_actions: &[],
        timer_startup_actions: &[],
        shutdown_reactions: &[],
        shutdown_actions: &[],
        routes: TinyMapRef::from_slice(&[]),
        required_bindings: TinyMapRef::from_slice(&[]),
        storage_bounds: &StorageBounds::new(0, 0, 0, 0, 0, 0),
    };

    assert_eq!(
        EnclaveImageView::new(image).unwrap_err(),
        ImageValidationError::ReferenceOutOfBounds {
            table: "image",
            index: 0,
            field: "root_reactor",
            target: "reactors",
            referenced: 0,
        }
    );
}
use core::cmp::Ordering;

#[test]
fn level_reaction_const_comparison_orders_by_level_then_reaction() {
    const FIRST: LevelReactionImage = LevelReactionImage::new(0, ReactionIndex::new(u32::MAX));
    const SECOND: LevelReactionImage = LevelReactionImage::new(1, ReactionIndex::new(0));
    const THIRD: LevelReactionImage = LevelReactionImage::new(1, ReactionIndex::new(1));
    const {
        assert!(FIRST.const_eq(FIRST));
        assert!(!SECOND.const_eq(LevelReactionImage::new(0, ReactionIndex::new(0))));
        assert!(!SECOND.const_eq(THIRD));
        assert!(matches!(FIRST.const_cmp(SECOND), Ordering::Less));
        assert!(matches!(SECOND.const_cmp(FIRST), Ordering::Greater));
        assert!(matches!(SECOND.const_cmp(THIRD), Ordering::Less));
        assert!(matches!(THIRD.const_cmp(SECOND), Ordering::Greater));
        assert!(matches!(SECOND.const_cmp(SECOND), Ordering::Equal));
    }
}
