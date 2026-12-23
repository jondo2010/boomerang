//! Check slot uniqueness, relationship targets and initializer capabilities.

use super::*;

#[derive(Default)]
struct Parts {
    reactors: Vec<ReactorSlot>,
    ports: Vec<PortSlot>,
    actions: Vec<ActionSlot>,
    reactions: Vec<ReactionSlot>,
    modes: Vec<ModeSlot>,
    states: Vec<StateSlot>,
    /// Payload codecs supplied to the descriptor builder.
    codecs: Vec<CodecSlot>,
    relationships: Vec<DescriptorRelationship>,
    groups: Vec<DescriptorPlacementGroup>,
    enclaves: Vec<DescriptorEnclave>,
}

fn reactor() -> ReactorSlot {
    ReactorSlot {
        capabilities: None,
        id: ReactorSlotId::new("Root").unwrap(),
        parent: None,
    }
}

fn port(name: &str) -> PortSlot {
    PortSlot {
        id: PortSlotId::new(format!("Root/{name}")).unwrap(),
        reactor: ReactorSlotId::new("Root").unwrap(),
        direction: PortDirection::Input,
    }
}

fn build(
    ports: Vec<PortSlot>,
    reactions: Vec<ReactionSlot>,
    relationships: Vec<DescriptorRelationship>,
) -> Result<ComponentDescriptor, DescriptorBuildError> {
    build_parts(Parts {
        reactors: vec![reactor()],
        ports,
        reactions,
        relationships,
        ..Parts::default()
    })
}

fn build_parts(parts: Parts) -> Result<ComponentDescriptor, DescriptorBuildError> {
    ComponentDescriptor::try_new(
        ContractId::new("example.contract").unwrap(),
        1,
        COMPONENT_DESCRIPTOR_MACRO_ABI,
        parts.reactors,
        parts.ports,
        parts.actions,
        parts.reactions,
        parts.modes,
        parts.states,
        parts.codecs,
        parts.relationships,
        parts.groups,
        parts.enclaves,
        DescriptorBounds::default(),
    )
}

#[test]
fn reaction_declaration_positions_reject_duplicates_and_gaps() {
    for positions in [[0, 0], [0, 2]] {
        let reactions = ["first", "second"]
            .into_iter()
            .zip(positions)
            .map(|(name, declaration_position)| ReactionSlot {
                declaration_position,
                external_effect: false,
                id: ReactionSlotId::new(format!("Root/{name}")).unwrap(),
                reactor: ReactorSlotId::new("Root").unwrap(),
            })
            .collect();
        assert!(matches!(
            build(vec![], reactions, vec![]),
            Err(DescriptorBuildError::InvalidReactionOrder { .. })
        ));
    }
}

#[test]
fn canonical_types_and_local_deployment_slots_are_preserved() {
    let root = ReactorSlotId::new("Root").unwrap();
    let relation = DescriptorRelationship {
        reaction: ReactionSlotId::new("Root/r").unwrap(),
        kind: DescriptorRelationshipKind::Mode,
        target: DescriptorRelationshipTarget::Mode(ModeSlotId::new("Root/m").unwrap()),
        mode_transition: Some(ModeTransitionKind::Reset),
        declaration_position: 0,
    };
    let descriptor = build_parts(Parts {
        reactors: vec![reactor()],
        reactions: vec![ReactionSlot {
            declaration_position: 0,
            external_effect: false,
            id: relation.reaction.clone(),
            reactor: root.clone(),
        }],
        modes: vec![ModeSlot {
            id: ModeSlotId::new("Root/m").unwrap(),
            reactor: root.clone(),
            parent: None,
            initial: true,
        }],
        relationships: vec![relation],
        groups: vec![
            DescriptorPlacementGroup {
                id: PlacementGroupSlotId::new("z").unwrap(),
                parent: None,
            },
            DescriptorPlacementGroup {
                id: PlacementGroupSlotId::new("a").unwrap(),
                parent: None,
            },
        ],
        enclaves: vec![
            DescriptorEnclave {
                id: EnclaveSlotId::new("z").unwrap(),
                root: root.clone(),
            },
            DescriptorEnclave {
                id: EnclaveSlotId::new("a").unwrap(),
                root,
            },
        ],
        ..Parts::default()
    })
    .unwrap();
    assert_eq!(
        descriptor.port_slots().first().map(|slot| slot.direction),
        None
    );
    assert_eq!(
        descriptor.relationships()[0].mode_transition,
        Some(ModeTransitionKind::Reset)
    );
    assert_eq!(descriptor.placement_groups()[0].id.to_string(), "a");
    assert_eq!(descriptor.enclaves()[0].id.to_string(), "a");
}

#[test]
fn duplicate_slots_and_dangling_relations_are_rejected() {
    assert!(matches!(
        build(vec![port("a"), port("a")], vec![], vec![]),
        Err(DescriptorBuildError::DuplicateSlot { kind: "port", .. })
    ));

    let missing_reaction = ReactionSlotId::new("Root/missing").unwrap();
    let relation = DescriptorRelationship {
        reaction: missing_reaction,
        kind: DescriptorRelationshipKind::Trigger,
        target: DescriptorRelationshipTarget::Lifecycle(DescriptorLifecycle::Startup),
        mode_transition: None,
        declaration_position: 0,
    };
    assert!(matches!(
        build(vec![], vec![], vec![relation]),
        Err(DescriptorBuildError::DanglingRelation { .. })
    ));

    let reaction = ReactionSlot {
        declaration_position: 0,
        external_effect: false,
        id: ReactionSlotId::new("Root/reaction").unwrap(),
        reactor: ReactorSlotId::new("Root").unwrap(),
    };
    let relation = DescriptorRelationship {
        reaction: reaction.id.clone(),
        kind: DescriptorRelationshipKind::Use,
        target: DescriptorRelationshipTarget::Port(PortSlotId::new("Root/missing").unwrap()),
        mode_transition: None,
        declaration_position: 0,
    };
    assert!(matches!(
        build(vec![], vec![reaction], vec![relation]),
        Err(DescriptorBuildError::DanglingRelation { .. })
    ));
}

#[test]
fn dangling_structural_references_are_rejected() {
    let missing_reactor = ReactorSlotId::new("Missing").unwrap();
    macro_rules! dangling {
        ($kind:literal, $field:ident: $value:expr) => {
            let mut parts = Parts {
                reactors: vec![reactor()],
                ..Parts::default()
            };
            parts.$field = $value;
            assert!(matches!(
                build_parts(parts),
                Err(DescriptorBuildError::DanglingReference {
                    owner_kind: $kind,
                    ..
                })
            ));
        };
    }
    dangling!("reactor", reactors: vec![ReactorSlot { capabilities: None, id: ReactorSlotId::new("Root").unwrap(), parent: Some(missing_reactor.clone()) }]);
    dangling!("port", ports: vec![PortSlot { id: PortSlotId::new("Root/p").unwrap(), reactor: missing_reactor.clone(), direction: PortDirection::Input }]);
    dangling!("action", actions: vec![ActionSlot { id: ActionSlotId::new("Root/a").unwrap(), reactor: missing_reactor.clone() }]);
    dangling!("reaction", reactions: vec![ReactionSlot { declaration_position: 0, external_effect: false, id: ReactionSlotId::new("Root/r").unwrap(), reactor: missing_reactor.clone() }]);
    dangling!("mode", modes: vec![ModeSlot { id: ModeSlotId::new("Root/m").unwrap(), reactor: missing_reactor.clone(), parent: None, initial: false }]);
    dangling!("state", states: vec![StateSlot { id: StateSlotId::new("Root/s").unwrap(), reactor: missing_reactor.clone() }]);
    dangling!("mode", modes: vec![ModeSlot { id: ModeSlotId::new("Root/m").unwrap(), reactor: ReactorSlotId::new("Root").unwrap(), parent: Some(ModeSlotId::new("Root/missing").unwrap()), initial: false }]);
    dangling!("placement group", groups: vec![DescriptorPlacementGroup { id: PlacementGroupSlotId::new("group").unwrap(), parent: Some(PlacementGroupSlotId::new("missing").unwrap()) }]);
    dangling!("Enclave", enclaves: vec![DescriptorEnclave { id: EnclaveSlotId::new("enclave").unwrap(), root: missing_reactor }]);
}
#[test]
fn initializer_capabilities_reject_missing_or_duplicate_action_slots() {
    for actions in [
        vec![ActionSlotId::new("Root/missing").unwrap()],
        vec![ActionSlotId::new("Root/sample").unwrap(); 2],
    ] {
        let mut root = reactor();
        root.capabilities = Some(InitializerCapabilities {
            source: Some("plant".into()),
            actions,
            clock_control: false,
            output_observer: false,
        });
        assert!(build_parts(Parts {
            reactors: vec![root],
            actions: vec![ActionSlot {
                id: ActionSlotId::new("Root/sample").unwrap(),
                reactor: ReactorSlotId::new("Root").unwrap()
            }],
            ..Parts::default()
        })
        .is_err());
    }
}
