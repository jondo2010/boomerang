//! Check declaration ownership, bank membership and topology consistency.

use super::*;

fn id<T: std::str::FromStr>(value: &str) -> T
where
    T::Err: fmt::Debug,
{
    value.parse().unwrap()
}

fn base(
    component: &str,
    root: &str,
    enclave: &str,
) -> (ApplicationTopologyBuilder, ReactorId, StableEnclaveId) {
    let mut builder = ApplicationTopologyBuilder::new("vehicle").unwrap();
    let component: ComponentInstanceId = id(component);
    let root: ReactorId = id(root);
    let enclave: StableEnclaveId = id(enclave);
    builder
        .add_component(ComponentInstance::new(component.to_string(), "contract", 1).unwrap())
        .unwrap();
    builder
        .add_reactor(Reactor::placed(
            root.clone(),
            component,
            None,
            None,
            enclave.clone(),
            None,
            None,
        ))
        .unwrap();
    builder.add_enclave(enclave.clone(), root.clone()).unwrap();
    (builder, root, enclave)
}

#[test]
fn top_level_reactor_identity_is_independent_of_component_path() {
    let mut builder = ApplicationTopologyBuilder::new("application").unwrap();
    let component: ComponentInstanceId = id("component/encoded-root");
    let root: ReactorId = id("raw-root");
    let enclave: StableEnclaveId = id("raw-root");
    builder
        .add_component(ComponentInstance::new(component.to_string(), "contract", 1).unwrap())
        .unwrap();
    builder
        .add_reactor(Reactor::placed(
            root.clone(),
            component,
            None,
            None,
            enclave.clone(),
            None,
            None,
        ))
        .unwrap();
    builder.add_enclave(enclave, root).unwrap();

    builder.finish().unwrap();
}

#[test]
fn separate_action_and_port_positions_finalize_and_preserve_relations() {
    let (mut builder, reactor, _) = base("vehicle", "vehicle/root", "vehicle/root");
    let a0: ActionId = id("vehicle/root/a0");
    let a1: ActionId = id("vehicle/root/a1");
    let p0: PortId = id("vehicle/root/p0");
    let p1: PortId = id("vehicle/root/p1");
    builder
        .add_action(
            a0.clone(),
            reactor.clone(),
            ActionKind::Logical {
                minimum_delay: None,
            },
            0,
            None,
        )
        .unwrap();
    builder
        .add_action(
            a1.clone(),
            reactor.clone(),
            ActionKind::Logical {
                minimum_delay: None,
            },
            1,
            None,
        )
        .unwrap();
    builder
        .add_port(
            p0.clone(),
            reactor.clone(),
            PortDirection::Input,
            None,
            0,
            None,
        )
        .unwrap();
    builder
        .add_port(
            p1.clone(),
            reactor.clone(),
            PortDirection::Output,
            None,
            1,
            None,
        )
        .unwrap();
    let reaction_id: ReactionId = id("vehicle/root/reaction");
    let relations = [
        ReactionRelation::new(
            ReactionRelationTarget::Action(a1.clone()),
            super::super::ReactionRelationFlags::EFFECT,
            1,
        ),
        ReactionRelation::new(
            ReactionRelationTarget::Port(p0.clone()),
            super::super::ReactionRelationFlags::TRIGGER | super::super::ReactionRelationFlags::USE,
            0,
        ),
        ReactionRelation::new(
            ReactionRelationTarget::Action(a0.clone()),
            super::super::ReactionRelationFlags::USE,
            0,
        ),
        ReactionRelation::new(
            ReactionRelationTarget::Port(p1.clone()),
            super::super::ReactionRelationFlags::EFFECT,
            1,
        ),
    ];
    builder
        .add_reaction(
            reaction_id.clone(),
            reactor,
            relations.clone(),
            ReactionOptions::default(),
        )
        .unwrap();

    let topology = builder.finish().unwrap();
    let reaction = topology.reaction(&reaction_id).unwrap();
    let expected = [
        relations[2].clone(),
        relations[0].clone(),
        relations[1].clone(),
        relations[3].clone(),
    ];
    assert_eq!(reaction.relations(), expected);
    assert!(reaction.relations()[2].flags().is_trigger());
    assert!(reaction.relations()[2].flags().is_use());
    assert_eq!(
        reaction
            .relations()
            .iter()
            .map(ReactionRelation::declaration_position)
            .collect::<Vec<_>>(),
        [0, 1, 0, 1]
    );
}

#[test]
fn reaction_interleaving_and_modal_membership_order_are_canonical() {
    fn build(reverse: bool) -> ApplicationTopology {
        let (mut builder, reactor, _) = base("vehicle", "vehicle/root", "vehicle/root");
        let active: ModeId = id("vehicle/root/active");
        let idle: ModeId = id("vehicle/root/idle");
        builder
            .add_mode(active.clone(), reactor.clone(), None, true)
            .unwrap();
        builder
            .add_mode(idle.clone(), reactor.clone(), None, false)
            .unwrap();

        let a0: ActionId = id("vehicle/root/a0");
        let a1: ActionId = id("vehicle/root/a1");
        let p0: PortId = id("vehicle/root/p0");
        let p1: PortId = id("vehicle/root/p1");
        builder
            .add_action(
                a0.clone(),
                reactor.clone(),
                ActionKind::Logical {
                    minimum_delay: None,
                },
                0,
                None,
            )
            .unwrap();
        builder
            .add_action(
                a1.clone(),
                reactor.clone(),
                ActionKind::Logical {
                    minimum_delay: None,
                },
                1,
                None,
            )
            .unwrap();
        builder
            .add_port(
                p0.clone(),
                reactor.clone(),
                PortDirection::Input,
                None,
                0,
                None,
            )
            .unwrap();
        builder
            .add_port(
                p1.clone(),
                reactor.clone(),
                PortDirection::Output,
                None,
                1,
                None,
            )
            .unwrap();

        let action0 = ReactionRelation::new(
            ReactionRelationTarget::Action(a0),
            super::super::ReactionRelationFlags::USE,
            0,
        );
        let action1 = ReactionRelation::new(
            ReactionRelationTarget::Action(a1),
            super::super::ReactionRelationFlags::EFFECT,
            1,
        );
        let port0 = ReactionRelation::new(
            ReactionRelationTarget::Port(p0),
            super::super::ReactionRelationFlags::TRIGGER,
            0,
        );
        let port1 = ReactionRelation::new(
            ReactionRelationTarget::Port(p1),
            super::super::ReactionRelationFlags::EFFECT,
            1,
        );
        let relations = if reverse {
            vec![port1, action1, port0, action0]
        } else {
            vec![action0, port0, action1, port1]
        };
        let options = if reverse {
            ReactionOptions {
                enabled_modes: vec![idle.clone(), active.clone()],
                reset_modes: vec![active, idle],
                ..ReactionOptions::default()
            }
        } else {
            ReactionOptions {
                enabled_modes: vec![active.clone(), idle.clone()],
                reset_modes: vec![idle, active],
                ..ReactionOptions::default()
            }
        };
        builder
            .add_reaction(id("vehicle/root/reaction"), reactor, relations, options)
            .unwrap();
        builder.finish().unwrap()
    }

    assert_eq!(build(false), build(true));
}

#[test]
fn reaction_modal_membership_sets_reject_duplicates() {
    for reset_modes in [false, true] {
        let (mut builder, reactor, _) = base("vehicle", "vehicle/root", "vehicle/root");
        let mode: ModeId = id("vehicle/root/mode");
        builder
            .add_mode(mode.clone(), reactor.clone(), None, true)
            .unwrap();
        let mut options = ReactionOptions::default();
        if reset_modes {
            options.reset_modes = vec![mode.clone(), mode];
        } else {
            options.enabled_modes = vec![mode.clone(), mode];
        }
        builder
            .add_reaction(id("vehicle/root/reaction"), reactor, [], options)
            .unwrap();
        assert!(matches!(
            builder.finish(),
            Err(TopologyBuildError::InvalidModalStructure { reason, .. })
                if reason.contains("duplicate")
        ));
    }
}

#[test]
fn child_reactor_rejects_a_different_component() {
    let (mut builder, root, enclave) = base("vehicle/a", "vehicle/a/root", "vehicle/a/root");
    let other: ComponentInstanceId = id("vehicle/b");
    builder
        .add_component(ComponentInstance::new("vehicle/b", "contract", 1).unwrap())
        .unwrap();
    builder
        .add_reactor(Reactor::placed(
            id("vehicle/a/root/child"),
            other,
            Some(root),
            None,
            enclave,
            None,
            None,
        ))
        .unwrap();
    assert!(matches!(
        builder.finish(),
        Err(TopologyBuildError::InvalidOwnership { .. })
    ));
}

#[test]
fn placement_group_must_be_an_immediate_child_of_its_parent() {
    let mut builder = ApplicationTopologyBuilder::new("vehicle").unwrap();
    let parent: PlacementGroupId = id("vehicle/b");
    builder.add_placement_group(parent.clone(), None).unwrap();
    builder
        .add_placement_group(id("vehicle/a"), Some(parent))
        .unwrap();
    assert!(matches!(
        builder.finish(),
        Err(TopologyBuildError::InvalidOwnership { .. })
    ));
}

#[test]
fn cyclic_reactor_parents_are_rejected_directly() {
    let (mut builder, _, enclave) = base("vehicle", "vehicle/root", "vehicle/root");
    let a: ReactorId = id("vehicle/root/a");
    let b: ReactorId = id("vehicle/root/a/b");
    builder
        .add_reactor(Reactor::placed(
            a.clone(),
            id("vehicle"),
            Some(b.clone()),
            None,
            enclave.clone(),
            None,
            None,
        ))
        .unwrap();
    builder
        .add_reactor(Reactor::placed(
            b,
            id("vehicle"),
            Some(a),
            None,
            enclave,
            None,
            None,
        ))
        .unwrap();
    assert!(matches!(
        builder.finish(),
        Err(TopologyBuildError::InvalidOwnership { .. })
    ));
}

#[test]
fn reactor_scope_mode_must_belong_to_its_structural_parent() {
    let (mut builder, root, enclave) = base("vehicle", "vehicle/root", "vehicle/root");
    let mode: ModeId = id("vehicle/root/mode");
    builder
        .add_mode(mode.clone(), root.clone(), None, true)
        .unwrap();
    builder
        .add_reactor(Reactor::placed(
            id("vehicle/root/child"),
            id("vehicle"),
            Some(root),
            None,
            enclave,
            None,
            Some(mode),
        ))
        .unwrap();
    assert!(builder.finish().is_ok());

    let (mut child_owned, root, enclave) = base("vehicle", "vehicle/root", "vehicle/root");
    let child: ReactorId = id("vehicle/root/child");
    let mode: ModeId = id("vehicle/root/child/mode");
    child_owned
        .add_mode(mode.clone(), child.clone(), None, true)
        .unwrap();
    child_owned
        .add_reactor(Reactor::placed(
            child,
            id("vehicle"),
            Some(root),
            None,
            enclave,
            None,
            Some(mode),
        ))
        .unwrap();
    assert!(matches!(
        child_owned.finish(),
        Err(TopologyBuildError::InvalidModalStructure { .. })
    ));

    let (mut unrelated, root, enclave) = base("vehicle", "vehicle/root", "vehicle/root");
    let sibling: ReactorId = id("vehicle/root/sibling");
    let mode: ModeId = id("vehicle/root/sibling/mode");
    unrelated
        .add_mode(mode.clone(), sibling.clone(), None, true)
        .unwrap();
    unrelated
        .add_reactor(Reactor::placed(
            sibling,
            id("vehicle"),
            Some(root.clone()),
            None,
            enclave.clone(),
            None,
            None,
        ))
        .unwrap();
    unrelated
        .add_reactor(Reactor::placed(
            id("vehicle/root/child"),
            id("vehicle"),
            Some(root),
            None,
            enclave,
            None,
            Some(mode),
        ))
        .unwrap();
    assert!(matches!(
        unrelated.finish(),
        Err(TopologyBuildError::InvalidModalStructure { .. })
    ));
}

#[test]
fn mode_paths_must_be_immediate_children_of_their_declared_parent() {
    let (mut root_case, root, _) = base("vehicle", "vehicle/root", "vehicle/root");
    root_case
        .add_mode(id("vehicle/root/deep/mode"), root, None, true)
        .unwrap();
    assert!(matches!(
        root_case.finish(),
        Err(TopologyBuildError::InvalidModalStructure { reason, .. })
            if reason.contains("vehicle/root")
    ));

    let (mut child_case, root, _) = base("vehicle", "vehicle/root", "vehicle/root");
    let parent: ModeId = id("vehicle/root/parent");
    child_case
        .add_mode(parent.clone(), root.clone(), None, true)
        .unwrap();
    child_case
        .add_mode(id("vehicle/root/wrong/child"), root, Some(parent), false)
        .unwrap();
    assert!(matches!(
        child_case.finish(),
        Err(TopologyBuildError::InvalidModalStructure { .. })
    ));
}

#[test]
fn enclave_accepts_a_disconnected_parentless_reactor() {
    let (mut builder, _, enclave) = base("vehicle", "vehicle/root", "vehicle/root");
    builder
        .add_reactor(Reactor::placed(
            id(r#"vehicle/other"root"#),
            id("vehicle"),
            None,
            None,
            enclave,
            None,
            None,
        ))
        .unwrap();
    use crate::compiler::LiniLayout;
    let topology = builder.finish().unwrap();
    for layout in [LiniLayout::Auto, LiniLayout::Panels, LiniLayout::Split] {
        let diagram = topology.lini_diagram(layout).main;
        assert!(diagram.contains("\"root\""));
        assert!(diagram.contains(r#"other\"root"#));
    }
}

#[test]
fn reaction_relation_target_must_belong_to_the_reaction_enclave() {
    fn finish(action_target: bool) -> Result<ApplicationTopology, TopologyBuildError> {
        let (mut builder, source, _) = base("vehicle", "vehicle/root", "vehicle/root");
        let target_reactor: ReactorId = id("vehicle/other");
        let target_enclave: StableEnclaveId = id("vehicle/other");
        builder
            .add_reactor(Reactor::placed(
                target_reactor.clone(),
                id("vehicle"),
                None,
                None,
                target_enclave.clone(),
                None,
                None,
            ))
            .unwrap();
        builder
            .add_enclave(target_enclave, target_reactor.clone())
            .unwrap();
        let target = if action_target {
            let action: ActionId = id("vehicle/other/action");
            builder
                .add_action(action.clone(), target_reactor, ActionKind::Startup, 0, None)
                .unwrap();
            ReactionRelationTarget::Action(action)
        } else {
            let port: PortId = id("vehicle/other/port");
            builder
                .add_port(
                    port.clone(),
                    target_reactor,
                    PortDirection::Input,
                    None,
                    0,
                    None,
                )
                .unwrap();
            ReactionRelationTarget::Port(port)
        };
        builder
            .add_reaction(
                id("vehicle/root/reaction"),
                source,
                [ReactionRelation::new(
                    target,
                    super::super::ReactionRelationFlags::EFFECT,
                    0,
                )],
                ReactionOptions::default(),
            )
            .unwrap();
        builder.finish()
    }

    for action_target in [true, false] {
        let error = finish(action_target).unwrap_err();
        assert!(matches!(
            error,
            TopologyBuildError::CrossEnclaveReactionRelation {
                reaction,
                reaction_enclave,
                target: ReactionRelationTarget::Action(_) | ReactionRelationTarget::Port(_),
                target_enclave,
            } if reaction == id("vehicle/root/reaction")
                && reaction_enclave == id("vehicle/root")
                && target_enclave == id("vehicle/other")
        ));
    }
}

#[test]
fn enclave_rejects_structural_ancestry_crossing_its_boundary() {
    let (mut builder, root, _) = base("vehicle", "vehicle/root", "vehicle/root");
    let nested: ReactorId = id("vehicle/root/nested");
    let enclave: StableEnclaveId = id("vehicle/root/nested");
    builder
        .add_reactor(Reactor::placed(
            nested.clone(),
            id("vehicle"),
            Some(root.clone()),
            None,
            enclave.clone(),
            None,
            None,
        ))
        .unwrap();
    builder.add_enclave(enclave.clone(), nested).unwrap();
    builder
        .add_reactor(Reactor::placed(
            id("vehicle/root/wrong"),
            id("vehicle"),
            Some(root),
            None,
            enclave,
            None,
            None,
        ))
        .unwrap();

    assert!(matches!(
        builder.finish(),
        Err(TopologyBuildError::InvalidOwnership { reason, .. })
            if reason.contains("crosses an enclave boundary")
    ));
}

#[test]
fn enclave_rejects_disconnected_member_when_declared_root_is_nested() {
    let mut builder = ApplicationTopologyBuilder::new("application").unwrap();
    let component: ComponentInstanceId = id("vehicle");
    let parent: ReactorId = id("vehicle/a");
    let nested: ReactorId = id("vehicle/a/b");
    let enclave: StableEnclaveId = id("vehicle/a/b");
    builder
        .add_component(ComponentInstance::new(component.to_string(), "contract", 1).unwrap())
        .unwrap();
    builder
        .add_reactor(Reactor::placed(
            parent.clone(),
            component.clone(),
            None,
            None,
            enclave.clone(),
            None,
            None,
        ))
        .unwrap();
    builder
        .add_reactor(Reactor::placed(
            nested.clone(),
            component,
            Some(parent),
            None,
            enclave.clone(),
            None,
            None,
        ))
        .unwrap();
    builder.add_enclave(enclave, nested).unwrap();

    assert!(matches!(
        builder.finish(),
        Err(TopologyBuildError::InvalidOwnership { reason, .. })
            if reason.contains("nested Enclave root")
    ));
}

#[test]
fn connection_hierarchy_rejects_every_illegal_direction_shape() {
    fn finish(
        source_owner: &str,
        source_direction: PortDirection,
        target_owner: &str,
        target_direction: PortDirection,
    ) -> Result<ApplicationTopology, TopologyBuildError> {
        let (mut builder, root, enclave) = base("vehicle", "vehicle/root", "vehicle/root");
        let left: ReactorId = id("vehicle/root/left");
        let right: ReactorId = id("vehicle/root/right");
        for child in [&left, &right] {
            builder
                .add_reactor(Reactor::placed(
                    child.clone(),
                    id("vehicle"),
                    Some(root.clone()),
                    None,
                    enclave.clone(),
                    None,
                    None,
                ))
                .unwrap();
        }
        let source_reactor: ReactorId = id(source_owner);
        let target_reactor: ReactorId = id(target_owner);
        let source: PortId = id(&format!("{source_owner}/source"));
        let target: PortId = id(&format!("{target_owner}/target"));
        builder
            .add_port(
                source.clone(),
                source_reactor,
                source_direction,
                None,
                0,
                None,
            )
            .unwrap();
        builder
            .add_port(
                target.clone(),
                target_reactor,
                target_direction,
                None,
                u32::from(source_owner == target_owner),
                None,
            )
            .unwrap();
        builder
            .add_connection(
                id("boundary/invalid"),
                source,
                target,
                ConnectionSemantics::Logical { after: None },
            )
            .unwrap();
        builder.finish()
    }

    let cases = [
        (
            "vehicle/root/left",
            PortDirection::Input,
            "vehicle/root/right",
            PortDirection::Input,
        ),
        (
            "vehicle/root",
            PortDirection::Output,
            "vehicle/root/left",
            PortDirection::Input,
        ),
        (
            "vehicle/root/left",
            PortDirection::Output,
            "vehicle/root/right",
            PortDirection::Output,
        ),
        (
            "vehicle/root",
            PortDirection::Input,
            "vehicle/root",
            PortDirection::Output,
        ),
    ];
    for (source_owner, source_direction, target_owner, target_direction) in cases {
        assert!(matches!(
            finish(
                source_owner,
                source_direction,
                target_owner,
                target_direction
            ),
            Err(TopologyBuildError::InvalidConnection { .. })
        ));
    }
}

#[test]
fn nested_enclave_root_retains_its_structural_parent() {
    let (mut builder, root, _) = base("vehicle", "vehicle/root", "vehicle/root");
    let nested: ReactorId = id("vehicle/root/nested");
    let enclave: StableEnclaveId = id("vehicle/root/nested");
    builder
        .add_reactor(Reactor::placed(
            nested.clone(),
            id("vehicle"),
            Some(root),
            None,
            enclave.clone(),
            None,
            None,
        ))
        .unwrap();
    builder.add_enclave(enclave, nested).unwrap();
    assert!(builder.finish().is_ok());
}

#[test]
fn reordered_input_produces_equal_canonical_topologies() {
    fn build(order: [&str; 3]) -> ApplicationTopology {
        let mut builder = ApplicationTopologyBuilder::new("vehicle").unwrap();
        for id in order {
            builder
                .add_component(ComponentInstance::new(id, "sensor.v1", 1).unwrap())
                .unwrap();
        }
        builder.finish().unwrap()
    }

    let forward = build(["vehicle/a", "vehicle/b", "vehicle/c"]);
    let reverse = build(["vehicle/c", "vehicle/b", "vehicle/a"]);
    assert_eq!(forward, reverse);
    assert_eq!(
        forward
            .components()
            .map(|(id, _)| id.to_string())
            .collect::<Vec<_>>(),
        ["vehicle/a", "vehicle/b", "vehicle/c"]
    );
}

#[test]
fn bank_member_rejects_empty_and_out_of_range_values() {
    assert_eq!(
        crate::compiler::BankMember::new(0, 0),
        Err(crate::compiler::InvalidBankMember::Empty)
    );
    assert_eq!(
        crate::compiler::BankMember::new(3, 3),
        Err(crate::compiler::InvalidBankMember::IndexOutOfBounds { index: 3, total: 3 })
    );
}

#[test]
fn reactor_and_port_bank_metadata_round_trip() {
    let (mut builder, root, enclave) = base("vehicle", "vehicle/root", "vehicle/root");
    let mut reactors = Vec::new();
    let mut ports = Vec::new();
    for index in 0..2 {
        let reactor: ReactorId = id(&format!("vehicle/root/sensors/#b{index}"));
        builder
            .add_reactor(Reactor::placed(
                reactor.clone(),
                id("vehicle"),
                Some(root.clone()),
                Some(crate::compiler::BankMember::new(index, 2).unwrap()),
                enclave.clone(),
                None,
                None,
            ))
            .unwrap();
        reactors.push(reactor);
        let port: PortId = id(&format!("vehicle/root/readings/#b{index}"));
        builder
            .add_port(
                port.clone(),
                root.clone(),
                PortDirection::Output,
                Some(crate::compiler::BankMember::new(index, 2).unwrap()),
                index,
                None,
            )
            .unwrap();
        let input: PortId = id(&format!("vehicle/root/inputs/#b{index}"));
        builder
            .add_port(
                input.clone(),
                root.clone(),
                PortDirection::Input,
                Some(crate::compiler::BankMember::new(index, 2).unwrap()),
                index + 2,
                None,
            )
            .unwrap();
        builder
            .add_connection(
                id(&format!("vehicle/link{index}")),
                port.clone(),
                input,
                crate::compiler::ConnectionSemantics::Logical { after: None },
            )
            .unwrap();
        ports.push(port);
    }
    let topology = builder.finish().unwrap();
    assert_eq!(topology.create_lini_graph().matches(" .bus\n").count(), 1);
    for (index, reactor) in reactors.iter().enumerate() {
        let bank = topology.reactor(reactor).unwrap().bank().unwrap();
        assert_eq!((bank.index(), bank.total()), (index as u32, 2));
    }
    for (index, port) in ports.iter().enumerate() {
        let bank = topology.port(port).unwrap().bank().unwrap();
        assert_eq!((bank.index(), bank.total()), (index as u32, 2));
    }
}

#[test]
fn action_positions_and_category_specific_timing_round_trip() {
    let (mut builder, reactor, _) = base("vehicle", "vehicle/root", "vehicle/root");
    let cases = [
        (
            "logical",
            ActionKind::Logical {
                minimum_delay: Some(time::Duration::milliseconds(1)),
            },
        ),
        (
            "physical",
            ActionKind::Physical {
                minimum_delay: Some(time::Duration::milliseconds(2)),
            },
        ),
        (
            "timer",
            ActionKind::Timer {
                offset: Some(time::Duration::milliseconds(3)),
                period: Some(time::Duration::milliseconds(4)),
            },
        ),
        ("startup", ActionKind::Startup),
        ("shutdown", ActionKind::Shutdown),
    ];
    let mut ids = Vec::new();
    for (position, (name, kind)) in cases.into_iter().enumerate() {
        let action: ActionId = id(&format!("vehicle/root/{name}"));
        builder
            .add_action(action.clone(), reactor.clone(), kind, position as u32, None)
            .unwrap();
        ids.push((action, kind, position as u32));
    }

    let topology = builder.finish().unwrap();
    for (id, kind, position) in ids {
        let action = topology.action(&id).unwrap();
        assert_eq!(action.kind(), kind);
        assert_eq!(action.declaration_position(), position);
    }
}

#[test]
fn logical_and_physical_connection_semantics_round_trip() {
    let (mut builder, reactor, _) = base("vehicle", "vehicle/root", "vehicle/root");
    let source: PortId = id("vehicle/root/source");
    let target: PortId = id("vehicle/root/target");
    builder
        .add_port(
            source.clone(),
            reactor.clone(),
            PortDirection::Output,
            None,
            0,
            None,
        )
        .unwrap();
    builder
        .add_port(target.clone(), reactor, PortDirection::Input, None, 1, None)
        .unwrap();
    let logical: BoundaryId = id("vehicle/logical");
    let physical: BoundaryId = id("vehicle/physical");
    let logical_semantics = crate::compiler::ConnectionSemantics::Logical {
        after: Some(time::Duration::milliseconds(5)),
    };
    let physical_semantics = crate::compiler::ConnectionSemantics::Physical {
        after: Some(time::Duration::milliseconds(6)),
    };
    builder
        .add_connection(
            logical.clone(),
            source.clone(),
            target.clone(),
            logical_semantics,
        )
        .unwrap();
    builder
        .add_connection(physical.clone(), source, target, physical_semantics)
        .unwrap();

    let topology = builder.finish().unwrap();
    assert_eq!(
        topology.connection(&logical).unwrap().semantics(),
        logical_semantics
    );
    assert_eq!(
        topology.connection(&physical).unwrap().semantics(),
        physical_semantics
    );
}

#[test]
fn named_reaction_typed_ordinal_is_logically_owned_by_its_reactor() {
    let (mut builder, reactor, _) = base("vehicle", "vehicle/root", "vehicle/root");
    builder
        .add_reaction(
            id("vehicle/root/update/#g0"),
            reactor,
            [],
            ReactionOptions::default(),
        )
        .unwrap();

    assert!(builder.finish().is_ok());
}

#[test]
fn bank_identity_index_must_match_metadata() {
    let (mut builder, reactor, _) = base("vehicle", "vehicle/root", "vehicle/root");
    builder
        .add_port(
            id("vehicle/root/readings/#b1"),
            reactor,
            PortDirection::Output,
            Some(crate::compiler::BankMember::new(0, 2).unwrap()),
            0,
            None,
        )
        .unwrap();

    assert!(matches!(
        builder.finish(),
        Err(TopologyBuildError::InvalidOwnership { .. })
    ));
}

#[test]
fn bank_metadata_requires_a_typed_bank_suffix() {
    let (mut builder, reactor, _) = base("vehicle", "vehicle/root", "vehicle/root");
    builder
        .add_port(
            id("vehicle/root/readings"),
            reactor,
            PortDirection::Output,
            Some(crate::compiler::BankMember::new(0, 1).unwrap()),
            0,
            None,
        )
        .unwrap();

    assert!(matches!(
        builder.finish(),
        Err(TopologyBuildError::InvalidOwnership { .. })
    ));
}

#[test]
fn typed_bank_suffix_requires_bank_metadata() {
    let (mut builder, reactor, _) = base("vehicle", "vehicle/root", "vehicle/root");
    builder
        .add_port(
            id("vehicle/root/readings/#b0"),
            reactor,
            PortDirection::Output,
            None,
            0,
            None,
        )
        .unwrap();

    assert!(matches!(
        builder.finish(),
        Err(TopologyBuildError::InvalidOwnership { .. })
    ));
}

#[test]
fn bank_family_totals_must_be_consistent() {
    let (mut builder, reactor, _) = base("vehicle", "vehicle/root", "vehicle/root");
    for (index, total) in [(0, 2), (1, 3)] {
        builder
            .add_port(
                id(&format!("vehicle/root/readings/#b{index}")),
                reactor.clone(),
                PortDirection::Output,
                Some(crate::compiler::BankMember::new(index, total).unwrap()),
                index,
                None,
            )
            .unwrap();
    }

    assert!(matches!(
        builder.finish(),
        Err(TopologyBuildError::InvalidOwnership { .. })
    ));
}

#[test]
fn bank_family_must_contain_every_declared_member() {
    let (mut builder, root, enclave) = base("vehicle", "vehicle/root", "vehicle/root");
    builder
        .add_reactor(Reactor::placed(
            id("vehicle/root/sensors/#b0"),
            id("vehicle"),
            Some(root),
            Some(crate::compiler::BankMember::new(0, 2).unwrap()),
            enclave,
            None,
            None,
        ))
        .unwrap();

    assert!(matches!(
        builder.finish(),
        Err(TopologyBuildError::InvalidOwnership { .. })
    ));
}

#[test]
fn ordinary_entity_cannot_share_a_banked_declaration_base() {
    let (mut builder, reactor, _) = base("vehicle", "vehicle/root", "vehicle/root");
    builder
        .add_port(
            id("vehicle/root/readings"),
            reactor.clone(),
            PortDirection::Output,
            None,
            0,
            None,
        )
        .unwrap();
    builder
        .add_port(
            id("vehicle/root/readings/#b0"),
            reactor,
            PortDirection::Output,
            Some(crate::compiler::BankMember::new(0, 1).unwrap()),
            1,
            None,
        )
        .unwrap();

    assert!(matches!(
        builder.finish(),
        Err(TopologyBuildError::InvalidOwnership { .. })
    ));
}

#[test]
fn action_rejects_typed_suffixes() {
    let (mut builder, reactor, _) = base("vehicle", "vehicle/root", "vehicle/root");
    builder
        .add_action(
            id("vehicle/root/#g0"),
            reactor,
            ActionKind::Logical {
                minimum_delay: None,
            },
            0,
            None,
        )
        .unwrap();

    assert!(matches!(
        builder.finish(),
        Err(TopologyBuildError::InvalidOwnership { .. })
    ));
}

#[test]
fn mode_rejects_typed_suffixes() {
    let (mut builder, reactor, _) = base("vehicle", "vehicle/root", "vehicle/root");
    builder
        .add_mode(id("vehicle/root/#b0"), reactor, None, true)
        .unwrap();

    assert!(matches!(
        builder.finish(),
        Err(TopologyBuildError::InvalidModalStructure { .. })
    ));
}

#[test]
fn reaction_rejects_bank_suffixes() {
    let (mut builder, reactor, _) = base("vehicle", "vehicle/root", "vehicle/root");
    builder
        .add_reaction(
            id("vehicle/root/#b0"),
            reactor,
            [],
            ReactionOptions::default(),
        )
        .unwrap();

    assert!(matches!(
        builder.finish(),
        Err(TopologyBuildError::InvalidOwnership { .. })
    ));
}

#[test]
fn generated_reaction_ordinals_must_be_contiguous() {
    let (mut builder, reactor, _) = base("vehicle", "vehicle/root", "vehicle/root");
    builder
        .add_reaction(
            id("vehicle/root/update/#g1"),
            reactor,
            [],
            ReactionOptions::default(),
        )
        .unwrap();

    assert!(matches!(
        builder.finish(),
        Err(TopologyBuildError::InvalidOwnership { .. })
    ));
}

#[test]
fn scalar_reaction_cannot_share_a_generated_family_base() {
    let (mut builder, reactor, _) = base("vehicle", "vehicle/root", "vehicle/root");
    for reaction in ["vehicle/root/update", "vehicle/root/update/#g0"] {
        builder
            .add_reaction(
                id(reaction),
                reactor.clone(),
                [],
                ReactionOptions::default(),
            )
            .unwrap();
    }

    assert!(matches!(
        builder.finish(),
        Err(TopologyBuildError::InvalidOwnership { entity, reason })
            if entity == "vehicle/root/update"
                && reason.contains("scalar and generated reaction family")
    ));
}

#[test]
fn approved_identity_grammar_shapes_are_accepted() {
    let (mut builder, root, enclave) = base("vehicle", "vehicle/root", "vehicle/root");
    builder
        .add_reactor(Reactor::placed(
            id("vehicle/root/sensors/#b0"),
            id("vehicle"),
            Some(root.clone()),
            Some(crate::compiler::BankMember::new(0, 1).unwrap()),
            enclave,
            None,
            None,
        ))
        .unwrap();
    for (position, reaction) in [
        "vehicle/root/update",
        "vehicle/root/#g0",
        "vehicle/root/refresh/#g0",
    ]
    .into_iter()
    .enumerate()
    {
        builder
            .add_reaction(
                id(reaction),
                root.clone(),
                [],
                ReactionOptions {
                    declaration_position: u32::try_from(position).unwrap(),
                    ..Default::default()
                },
            )
            .unwrap();
    }

    assert!(builder.finish().is_ok());
}

#[test]
fn reaction_declaration_positions_reject_duplicates_and_gaps() {
    for positions in [[0, 0], [0, 2]] {
        let (mut builder, reactor, _) = base("vehicle", "vehicle/root", "vehicle/root");
        for (name, position) in ["first", "second"].into_iter().zip(positions) {
            builder
                .add_reaction(
                    id(&format!("vehicle/root/{name}")),
                    reactor.clone(),
                    [],
                    ReactionOptions {
                        declaration_position: position,
                        ..Default::default()
                    },
                )
                .unwrap();
        }
        assert!(
            matches!(builder.finish(), Err(TopologyBuildError::InvalidOwnership { reason, .. }) if reason.contains("reaction declaration positions"))
        );
    }
}

#[test]
fn duplicate_action_declaration_positions_are_rejected() {
    let (mut builder, reactor, _) = base("vehicle", "vehicle/root", "vehicle/root");
    for name in ["first", "second"] {
        builder
            .add_action(
                id(&format!("vehicle/root/{name}")),
                reactor.clone(),
                ActionKind::Logical {
                    minimum_delay: None,
                },
                0,
                None,
            )
            .unwrap();
    }

    assert!(matches!(
        builder.finish(),
        Err(TopologyBuildError::InvalidOwnership { .. })
    ));
}

#[test]
fn gapped_action_declaration_positions_are_rejected() {
    let (mut builder, reactor, _) = base("vehicle", "vehicle/root", "vehicle/root");
    for (name, position) in [("first", 0), ("second", 2)] {
        builder
            .add_action(
                id(&format!("vehicle/root/{name}")),
                reactor.clone(),
                ActionKind::Logical {
                    minimum_delay: None,
                },
                position,
                None,
            )
            .unwrap();
    }

    assert!(matches!(
        builder.finish(),
        Err(TopologyBuildError::InvalidOwnership { .. })
    ));
}

#[test]
fn duplicate_port_declaration_positions_are_rejected() {
    let (mut builder, reactor, _) = base("vehicle", "vehicle/root", "vehicle/root");
    for name in ["first", "second"] {
        builder
            .add_port(
                id(&format!("vehicle/root/{name}")),
                reactor.clone(),
                PortDirection::Output,
                None,
                0,
                None,
            )
            .unwrap();
    }

    assert!(matches!(
        builder.finish(),
        Err(TopologyBuildError::InvalidOwnership { .. })
    ));
}

#[test]
fn gapped_port_declaration_positions_are_rejected() {
    let (mut builder, reactor, _) = base("vehicle", "vehicle/root", "vehicle/root");
    for (name, position) in [("first", 0), ("second", 2)] {
        builder
            .add_port(
                id(&format!("vehicle/root/{name}")),
                reactor.clone(),
                PortDirection::Output,
                None,
                position,
                None,
            )
            .unwrap();
    }

    assert!(matches!(
        builder.finish(),
        Err(TopologyBuildError::InvalidOwnership { .. })
    ));
}

#[test]
fn action_and_port_positions_form_independent_sequences() {
    let (mut builder, reactor, _) = base("vehicle", "vehicle/root", "vehicle/root");
    for (name, position) in [("a0", 0), ("a1", 1)] {
        builder
            .add_action(
                id(&format!("vehicle/root/{name}")),
                reactor.clone(),
                ActionKind::Logical {
                    minimum_delay: None,
                },
                position,
                None,
            )
            .unwrap();
    }
    for (name, position) in [("p0", 0), ("p1", 1)] {
        builder
            .add_port(
                id(&format!("vehicle/root/{name}")),
                reactor.clone(),
                PortDirection::Output,
                None,
                position,
                None,
            )
            .unwrap();
    }

    assert!(builder.finish().is_ok());
}

#[test]
fn component_identity_rejects_terminal_and_internal_typed_segments() {
    for component in ["vehicle/#b0", "vehicle/#g0/sensor"] {
        let mut builder = ApplicationTopologyBuilder::new("vehicle").unwrap();
        builder
            .add_component(ComponentInstance::new(component, "sensor.v1", 1).unwrap())
            .unwrap();

        assert!(matches!(
            builder.finish(),
            Err(TopologyBuildError::InvalidOwnership { .. })
        ));
    }
}

#[test]
fn root_placement_group_identity_rejects_typed_segments() {
    let mut builder = ApplicationTopologyBuilder::new("vehicle").unwrap();
    builder
        .add_placement_group(id("placement/#b0"), None)
        .unwrap();

    assert!(matches!(
        builder.finish(),
        Err(TopologyBuildError::InvalidOwnership { .. })
    ));
}

#[test]
fn nested_placement_group_identity_rejects_internal_typed_segments() {
    let mut builder = ApplicationTopologyBuilder::new("vehicle").unwrap();
    let parent: PlacementGroupId = id("placement/#g0");
    builder.add_placement_group(parent.clone(), None).unwrap();
    builder
        .add_placement_group(id("placement/#g0/child"), Some(parent))
        .unwrap();

    assert!(matches!(
        builder.finish(),
        Err(TopologyBuildError::InvalidOwnership { .. })
    ));
}

fn topology_with_connection(boundary: &str) -> ApplicationTopologyBuilder {
    let (mut builder, reactor, _) = base("vehicle", "vehicle/root", "vehicle/root");
    let source: PortId = id("vehicle/root/source");
    let target: PortId = id("vehicle/root/target");
    builder
        .add_port(
            source.clone(),
            reactor.clone(),
            PortDirection::Output,
            None,
            0,
            None,
        )
        .unwrap();
    builder
        .add_port(target.clone(), reactor, PortDirection::Input, None, 1, None)
        .unwrap();
    builder
        .add_connection(
            id(boundary),
            source,
            target,
            ConnectionSemantics::Logical { after: None },
        )
        .unwrap();
    builder
}

#[test]
fn boundary_identity_rejects_bank_segments() {
    assert!(matches!(
        topology_with_connection("vehicle/#b0").finish(),
        Err(TopologyBuildError::InvalidOwnership { .. })
    ));
}

#[test]
fn boundary_identity_rejects_generated_segments() {
    assert!(matches!(
        topology_with_connection("vehicle/#g0/link").finish(),
        Err(TopologyBuildError::InvalidOwnership { .. })
    ));
}

#[test]
fn enclave_identity_is_independent_of_its_root_reactor_path() {
    let mut builder = ApplicationTopologyBuilder::new("vehicle").unwrap();
    let component: ComponentInstanceId = id("vehicle");
    let root: ReactorId = id("vehicle/root");
    let enclave: StableEnclaveId = id("vehicle/enclave");
    builder
        .add_component(ComponentInstance::new("vehicle", "vehicle.v1", 1).unwrap())
        .unwrap();
    builder
        .add_reactor(Reactor::placed(
            root.clone(),
            component,
            None,
            None,
            enclave.clone(),
            None,
            None,
        ))
        .unwrap();
    builder.add_enclave(enclave, root).unwrap();

    assert!(builder.finish().is_ok());
}

#[test]
fn banked_enclave_root_uses_the_exact_reactor_path() {
    let mut builder = ApplicationTopologyBuilder::new("vehicle").unwrap();
    let component: ComponentInstanceId = id("vehicle");
    let root: ReactorId = id("vehicle/sensor/#b0");
    let enclave: StableEnclaveId = id("vehicle/sensor/#b0");
    builder
        .add_component(ComponentInstance::new("vehicle", "sensor.v1", 1).unwrap())
        .unwrap();
    builder
        .add_reactor(Reactor::placed(
            root.clone(),
            component,
            None,
            Some(crate::compiler::BankMember::new(0, 1).unwrap()),
            enclave.clone(),
            None,
            None,
        ))
        .unwrap();
    builder.add_enclave(enclave, root).unwrap();

    assert!(builder.finish().is_ok());
}
