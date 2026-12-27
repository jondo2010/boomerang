//! Declaration rejection tests before machine construction or application initialization.
//!
//! These cases vary checked images, available binding kinds, physical-mapping declarations, and selected effect capabilities.
//! Storage checks distinguish exact complete domains from minimum bounded resource capacity.
use super::*;
use crate::test_support::images::*;
use tinymap::TinyMapRef;
/// Verifies that setup rejects missing callbacks and physical mapping.
#[test]
fn setup_rejects_missing_callbacks_and_physical_mapping() {
    /// Test binding registry that reports every required callback as absent.
    struct Missing;
    impl BindingRegistry for Missing {
        /// Reports that no callback exists at the requested binding slot.
        fn kind(&self, _: BindingSlotIndex) -> Option<BindingKind> {
            None
        }
    }
    assert!(
        matches!(Prepared::new(local(),profile(),&Missing,false),Err(SetupError::Binding{slot}) if slot==BindingSlotIndex::new(0))
    );
    let policies = [ReactionPolicyImage {
        deadline: Some(StartDeadlineImage {
            relative_nanos: 2,
            on_miss: DeadlineMissImage::Skip,
        }),
        ..POLICY
    }];
    let checked = || {
        LocalScheduleView::new(
            EnclaveImageView::new(IMAGE.clone()).unwrap(),
            LocalScheduleImage {
                reactions: TinyMapRef::from_slice(&policies),
                ..LOCAL
            },
        )
        .unwrap()
    };
    assert!(matches!(
        Prepared::new(checked(), profile(), &Bindings, false),
        Err(SetupError::Timing)
    ));
    let p = ExecutionProfile {
        physical_mapping: true,
        ..profile()
    };
    assert!(Prepared::new(checked(), p, &Bindings, false).is_ok());
}
/// Verifies that prohibited late and deferred policies fail before initialization.
#[test]
fn prohibited_late_and_deferred_policies_fail_before_initialization() {
    let policies = [ReactionPolicyImage {
        deadline: Some(StartDeadlineImage {
            relative_nanos: 0,
            on_miss: DeadlineMissImage::ExecuteLate,
        }),
        ..POLICY
    }];
    let checked = || {
        LocalScheduleView::new(
            EnclaveImageView::new(IMAGE.clone()).unwrap(),
            LocalScheduleImage {
                reactions: TinyMapRef::from_slice(&policies),
                ..LOCAL
            },
        )
        .unwrap()
    };
    assert!(matches!(
        Prepared::new(
            checked(),
            ExecutionProfile {
                physical_mapping: true,
                ..profile()
            },
            &Bindings,
            false
        ),
        Err(SetupError::Policy { .. })
    ));
    let policies = [ReactionPolicyImage {
        deferred_operations: 1,
        ..POLICY
    }];
    let checked = LocalScheduleView::new(
        EnclaveImageView::new(IMAGE.clone()).unwrap(),
        LocalScheduleImage {
            reactions: TinyMapRef::from_slice(&policies),
            capacities: LocalCapacityImage {
                deferred_operations: 1,
                acknowledgments: 1,
                ..CAPACITIES
            },
            ..LOCAL
        },
    )
    .unwrap();
    assert!(matches!(
        Prepared::new(checked, profile(), &Bindings, false),
        Err(SetupError::Unsupported { .. })
    ));
}

/// Verifies that storage domains require exact shape.
#[test]
fn storage_domains_require_exact_shape() {
    let prepared = Prepared::new(local(), profile(), &Bindings, false).unwrap();
    let shape = crate::storage::StorageShape {
        reactors: 1,
        actions: 1,
        modes: 0,
        scopes: 1,
        reactions: 1,
        events: 8,
        commands: 4,
        admissions: 2,
        active_invocations: 1,
    };
    assert!(prepared.check_storage(shape).is_ok());
    assert!(matches!(
        prepared.check_storage(crate::storage::StorageShape {
            reactors: 2,
            ..shape
        }),
        Err(SetupError::Capacity {
            resource: "reactors"
        })
    ));
    assert!(matches!(
        prepared.check_storage(crate::storage::StorageShape {
            commands: 0,
            ..shape
        }),
        Err(SetupError::Capacity {
            resource: "commands"
        })
    ));
}

/// Verifies that deferred submissions require a supervised external effect.
#[test]
fn deferred_submissions_require_a_supervised_external_effect() {
    let base = local();
    let policies = [ReactionPolicyImage {
        deferred_operations: 1,
        ..POLICY
    }];
    let local_image = LocalScheduleImage {
        reactions: tinymap::TinyMapRef::from_slice(&policies),
        capacities: LocalCapacityImage {
            deferred_operations: 1,
            acknowledgments: 1,
            ..CAPACITIES
        },
        ..*base.local()
    };
    for contract in [None, Some(EffectContract::Unsupervised)] {
        let reactions = [REACTIONS[0].clone().with_effect_contract(contract)];
        let image = EnclaveImageView::new(EnclaveImage {
            reactions: TinyMapRef::from_slice(&reactions),
            ..IMAGE.clone()
        })
        .unwrap();
        let view = LocalScheduleView::new(image, local_image).unwrap();
        let profile = ExecutionProfile {
            physical_mapping: true,
            ..profile()
        };
        assert!(matches!(Prepared::new(view, profile, &Bindings, true),
            Err(SetupError::Policy { reaction }) if reaction == ReactionIndex::new(0)));
    }
}

#[test]
fn response_requires_the_declared_commitment_point() {
    struct Device;
    impl BindingRegistry for Device {
        fn kind(&self, slot: BindingSlotIndex) -> Option<BindingKind> {
            Bindings.kind(slot)
        }
        fn required_commitment(&self, _: BindingSlotIndex) -> Option<CommitmentPoint> {
            Some(CommitmentPoint::Application)
        }
    }
    let profile = ExecutionProfile {
        physical_mapping: true,
        ..profile()
    };
    for contract in [
        None,
        Some(EffectContract::Unsupervised),
        Some(EffectContract::Supervised(CommitmentPoint::DriverDefined)),
        Some(EffectContract::Supervised(CommitmentPoint::QueueAcceptance)),
        Some(EffectContract::Supervised(CommitmentPoint::Application)),
    ] {
        let reactions = [REACTIONS[0].clone().with_effect_contract(contract)];
        let image = EnclaveImageView::new(EnclaveImage {
            reactions: TinyMapRef::from_slice(&reactions),
            ..IMAGE.clone()
        })
        .unwrap();
        let result = Prepared::new(
            LocalScheduleView::new(image, LOCAL).unwrap(),
            profile,
            &Device,
            false,
        );
        if contract == Some(EffectContract::Supervised(CommitmentPoint::Application)) {
            assert!(result.is_ok());
        } else {
            assert!(matches!(result, Err(SetupError::Binding { .. })));
        }
    }
}
