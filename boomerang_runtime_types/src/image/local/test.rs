//! Verifies local policy companion representation contracts.
use super::*;
use crate::image::test_support::IMAGE;

#[test]
fn route_companion_rejects_missing_rows_and_foreign_reaction_keys() {
    let make = |routes| {
        LocalScheduleView::new(EnclaveImageView::new(IMAGE).unwrap(), COMPANION)
            .unwrap()
            .with_routes(routes)
    };
    assert!(matches!(
        make(LocalRouteScheduleImage::EMPTY),
        Err(ImageValidationError::LocalTableLength {
            table: "route dependencies",
            ..
        })
    ));
    let rows = [RouteDependencyImage {
        local_source: None,
        upstream: SliceRange::new(0, 0),
        shutdown: false,
        reactions: SliceRange::new(0, 1),
        actions: SliceRange::new(0, 0),
        reactors: SliceRange::new(0, 0),
    }; 1];
    let image = LocalRouteScheduleImage {
        routes: TinyMapRef::from_slice(&rows),
        reactions: &[ReactionIndex::new(99)],
        ..LocalRouteScheduleImage::EMPTY
    };
    assert!(matches!(
        make(image),
        Err(ImageValidationError::ReferenceOutOfBounds {
            field: "reactions",
            referenced: 99,
            ..
        })
    ));
}

#[test]
fn route_companion_cannot_forge_a_local_source_for_a_foreign_inbound() {
    let rows = [RouteDependencyImage {
        local_source: Some(RouteIndex::new(0)),
        upstream: SliceRange::new(0, 0),
        shutdown: false,
        actions: SliceRange::new(0, 0),
        reactions: SliceRange::new(0, 0),
        reactors: SliceRange::new(0, 0),
    }];
    let view = LocalScheduleView::new(EnclaveImageView::new(IMAGE).unwrap(), COMPANION).unwrap();
    assert!(matches!(
        view.with_routes(LocalRouteScheduleImage {
            routes: TinyMapRef::from_slice(&rows),
            ..LocalRouteScheduleImage::EMPTY
        }),
        Err(ImageValidationError::OwnershipMismatch {
            field: "local_source",
            ..
        })
    ));
}
#[test]
fn route_companion_rejects_outbound_upstream_entries() {
    let endpoints = [RouteImage::new(
        BoundaryId::new("pipe"),
        PortIndex::new(0),
        RouteDirection::Outbound,
        TimingDomain::Logical,
        0,
    )];
    let image = EnclaveImage {
        routes: TinyMapRef::from_slice(&endpoints),
        ..IMAGE
    };
    let rows = [RouteDependencyImage {
        local_source: None,
        upstream: SliceRange::new(0, 1),
        shutdown: false,
        actions: SliceRange::new(0, 0),
        reactions: SliceRange::new(0, 0),
        reactors: SliceRange::new(0, 0),
    }];
    let view = LocalScheduleView::new(EnclaveImageView::new(image).unwrap(), COMPANION).unwrap();
    assert!(matches!(
        view.with_routes(LocalRouteScheduleImage {
            routes: TinyMapRef::from_slice(&rows),
            upstream: &[RouteIndex::new(0)],
            ..LocalRouteScheduleImage::EMPTY
        }),
        Err(ImageValidationError::OwnershipMismatch {
            field: "upstream",
            ..
        })
    ));
}

/// Default reaction policy without deadlines or deferred operations.
const POLICY: ReactionPolicyImage = ReactionPolicyImage {
    priority: 0,
    deadline: None,
    deferred_operations: 0,
};
/// Complete reaction-policy domain used by companion validation tests.
const POLICIES: [ReactionPolicyImage; 2] = [POLICY; 2];
/// Canonical affected-reactor ranges for the fixture's dense domains.
const RANGES: [SliceRange<ReactorIndex>; 2] = [SliceRange::new(0, 2); 2];
/// Canonical reactor identities referenced by the companion ranges.
const DEPENDANTS: [ReactorIndex; 2] = [ReactorIndex::new(0), ReactorIndex::new(1)];
/// Borrowed local policy fixture for structural validation.
const COMPANION: LocalScheduleImage<'static> = LocalScheduleImage {
    reactions: TinyMapRef::from_slice(&POLICIES),
    action_dependants: TinyMapRef::from_slice(&[SliceRange::new(0, 2)]),
    reaction_dependants: TinyMapRef::from_slice(&RANGES),
    dependants: &DEPENDANTS,
    capacities: LocalCapacityImage {
        events: 8,
        admissions: 1,
        active_invocations: 1,
        commands_per_invocation: 4,
        deferred_operations: 0,
        acknowledgments: 0,
        work_per_turn: 1,
    },
};
/// Const-validated descriptor and companion used by the neutral contract tests.
const VALID: LocalScheduleView<'static> = match LocalScheduleView::new(
    match EnclaveImageView::new(IMAGE) {
        Ok(v) => v,
        Err(_) => panic!("image"),
    },
    COMPANION,
) {
    Ok(v) => v,
    Err(_) => panic!("local"),
};
/// Verifies that const companion retains its checked image.
#[test]
fn const_companion_retains_its_checked_image() {
    let source = VALID;
    let shared = source.shared();
    assert_eq!(shared.enclave().reactions().len(), 2);
    assert!(shared.same_backing(&source.shared()));
    assert!(shared.same_backing(&shared.reborrow()));
    assert!(shared.same_backing(&shared.shared()));
    assert!(shared.same_backing(&VALID));
    assert!(VALID.same_backing(&shared));

    let mut companion = COMPANION;
    companion.capacities.work_per_turn = 2;
    let other = LocalScheduleView::new(source.enclave().reborrow(), companion).unwrap();
    assert!(!shared.same_backing(&other.shared()));
    assert!(!other.shared().same_backing(&shared));
}
/// Verifies that invalid companions report structural fields.
#[test]
fn invalid_companions_report_structural_fields() {
    /// Validates a mutated companion against the shared neutral descriptor.
    fn make(
        companion: LocalScheduleImage<'_>,
    ) -> Result<LocalScheduleView<'_>, ImageValidationError<'_>> {
        LocalScheduleView::new(EnclaveImageView::new(IMAGE).unwrap(), companion)
    }
    assert!(matches!(
        make(LocalScheduleImage {
            reactions: TinyMapRef::from_slice(&[]),
            ..COMPANION
        }),
        Err(ImageValidationError::LocalTableLength {
            table: "reaction policies",
            ..
        })
    ));
    assert!(matches!(
        make(LocalScheduleImage {
            dependants: &[ReactorIndex::new(0), ReactorIndex::new(99)],
            ..COMPANION
        }),
        Err(ImageValidationError::ReferenceOutOfBounds {
            table: "action dependants",
            referenced: 99,
            ..
        })
    ));
    assert!(matches!(
        make(LocalScheduleImage {
            dependants: &[ReactorIndex::new(0), ReactorIndex::new(0)],
            ..COMPANION
        }),
        Err(ImageValidationError::DuplicateEntry { .. })
    ));
    assert!(matches!(
        make(LocalScheduleImage {
            dependants: &[ReactorIndex::new(1), ReactorIndex::new(0)],
            ..COMPANION
        }),
        Err(ImageValidationError::EntriesNotSorted { .. })
    ));
    for (width, commands) in [(0, 4), (u32::MAX, 4), (1, u32::MAX)] {
        let mut c = COMPANION;
        c.capacities.active_invocations = width;
        c.capacities.commands_per_invocation = commands;
        assert!(matches!(
            make(c),
            Err(ImageValidationError::InvalidLocalPolicy {
                field: "active_invocations",
                ..
            })
        ));
    }
    let mut c = COMPANION;
    c.capacities.work_per_turn = 0;
    assert!(matches!(
        make(c),
        Err(ImageValidationError::InvalidLocalPolicy {
            field: "work_per_turn",
            ..
        })
    ));
    let mut p = POLICIES;
    p[0].deadline = Some(StartDeadlineImage {
        relative_nanos: 2,
        on_miss: DeadlineMissImage::Handler(ReactionIndex::new(1)),
    });
    assert!(matches!(
        make(LocalScheduleImage {
            reactions: TinyMapRef::from_slice(&p),
            ..COMPANION
        }),
        Err(ImageValidationError::OwnershipMismatch {
            field: "deadline handler",
            ..
        })
    ));
    p[0].deadline = Some(StartDeadlineImage {
        relative_nanos: 2,
        on_miss: DeadlineMissImage::Handler(ReactionIndex::new(0)),
    });
    assert!(matches!(
        make(LocalScheduleImage {
            reactions: TinyMapRef::from_slice(&p),
            ..COMPANION
        }),
        Err(ImageValidationError::InvalidLocalPolicy {
            field: "deadline handler chain",
            ..
        })
    ));
}
