//! Access-proof scenarios with inherited and nested modes, shared writes, and replacement effects.

use super::super::canonical_port_representatives;
use super::*;
use crate::compiler::{
    local::policy::{Deadline, Miss, Policy},
    ApplicationTopologyBuilder, ComponentInstance, ComponentInstanceId, ModeTransition,
    ModeTransitionKind, PlacementGroupId, PortDirection, ReactionOptions, ReactionRelation,
    ReactionRelationFlags, Reactor,
};

fn fixture() -> ApplicationTopologyBuilder {
    let mut builder = ApplicationTopologyBuilder::new("app").unwrap();
    builder
        .add_component(ComponentInstance::new("app", "test.access", 1).unwrap())
        .unwrap();
    let placement = PlacementGroupId::new("placement/root").unwrap();
    builder
        .add_placement_group(placement.clone(), None)
        .unwrap();
    let root = ReactorId::new("root").unwrap();
    let enclave = StableEnclaveId::new("root").unwrap();
    builder
        .add_reactor(Reactor::placed(
            root.clone(),
            ComponentInstanceId::new("app").unwrap(),
            None,
            None,
            enclave.clone(),
            Some(placement),
            None,
        ))
        .unwrap();
    builder.add_enclave(enclave.clone(), root.clone()).unwrap();
    for (name, parent, initial) in [
        ("root/active", None, true),
        ("root/idle", None, false),
        ("root/active/inner", Some("root/active"), true),
    ] {
        builder
            .add_mode(
                ModeId::new(name).unwrap(),
                root.clone(),
                parent.map(|parent| ModeId::new(parent).unwrap()),
                initial,
            )
            .unwrap();
    }
    for (name, scope) in [
        ("root/child", Some("root/active/inner")),
        ("root/other", Some("root/idle")),
        ("root/free", None),
    ] {
        builder
            .add_reactor(Reactor::placed(
                ReactorId::new(name).unwrap(),
                ComponentInstanceId::new("app").unwrap(),
                Some(root.clone()),
                None,
                enclave.clone(),
                None,
                scope.map(|scope| ModeId::new(scope).unwrap()),
            ))
            .unwrap();
    }
    builder
        .add_port(
            PortId::new("root/shared").unwrap(),
            root,
            PortDirection::Output,
            None,
            0,
            None,
        )
        .unwrap();
    builder
}

fn reaction(
    builder: &mut ApplicationTopologyBuilder,
    owner: &str,
    name: &str,
    options: ReactionOptions,
    writes: bool,
) {
    let relations = writes.then(|| {
        ReactionRelation::new(
            ReactionRelationTarget::Port(PortId::new("root/shared").unwrap()),
            ReactionRelationFlags::EFFECT,
            0,
        )
    });
    builder
        .add_reaction(
            ReactionId::new(format!("{owner}/{name}")).unwrap(),
            ReactorId::new(owner).unwrap(),
            relations,
            options,
        )
        .unwrap();
}

fn compiled_levels(
    builder: ApplicationTopologyBuilder,
    customize: impl FnOnce(&mut Policies),
) -> BTreeMap<ReactionId, u32> {
    let topology = builder.finish().unwrap();
    let mut policies = topology
        .reactions()
        .map(|(id, _)| (id.clone(), Policy::default()))
        .collect();
    customize(&mut policies);
    levels(
        &topology,
        &StableEnclaveId::new("root").unwrap(),
        &topology.reactions().collect::<Vec<_>>(),
        &canonical_port_representatives(&topology),
        Some(&policies),
    )
    .unwrap()
}

#[test]
fn nested_modes_do_not_establish_exclusion_between_simultaneous_writers() {
    let mut builder = fixture();
    reaction(
        &mut builder,
        "root",
        "write",
        ReactionOptions {
            mode: Some(ModeId::new("root/active").unwrap()),
            ..Default::default()
        },
        true,
    );
    reaction(
        &mut builder,
        "root/child",
        "write",
        ReactionOptions::default(),
        true,
    );
    reaction(
        &mut builder,
        "root/other",
        "write",
        ReactionOptions::default(),
        true,
    );
    reaction(
        &mut builder,
        "root/free",
        "work",
        ReactionOptions::default(),
        false,
    );
    let levels = compiled_levels(builder, |_| {});
    assert_eq!(levels[&ReactionId::new("root/child/write").unwrap()], 0);
    assert_eq!(levels[&ReactionId::new("root/write").unwrap()], 1);
    assert_eq!(levels[&ReactionId::new("root/other/write").unwrap()], 0);
    assert_eq!(levels[&ReactionId::new("root/free/work").unwrap()], 0);
}

#[test]
fn transitions_exclude_callbacks_in_nested_target_scopes() {
    let mut builder = fixture();
    reaction(
        &mut builder,
        "root",
        "change",
        ReactionOptions {
            transition: Some(ModeTransition::new(
                ModeId::new("root/active").unwrap(),
                ModeTransitionKind::Reset,
            )),
            ..Default::default()
        },
        false,
    );
    reaction(
        &mut builder,
        "root/child",
        "work",
        ReactionOptions::default(),
        false,
    );
    reaction(
        &mut builder,
        "root/free",
        "work",
        ReactionOptions::default(),
        false,
    );
    let levels = compiled_levels(builder, |_| {});
    assert_eq!(levels[&ReactionId::new("root/change").unwrap()], 0);
    assert_eq!(levels[&ReactionId::new("root/child/work").unwrap()], 1);
    assert_eq!(levels[&ReactionId::new("root/free/work").unwrap()], 0);
}

#[test]
fn replacement_transitions_belong_to_the_invoking_reactions_footprint() {
    let mut builder = fixture();
    reaction(
        &mut builder,
        "root",
        "body",
        ReactionOptions::default(),
        false,
    );
    reaction(
        &mut builder,
        "root",
        "handler",
        ReactionOptions {
            declaration_position: 1,
            transition: Some(ModeTransition::new(
                ModeId::new("root/active").unwrap(),
                ModeTransitionKind::Reset,
            )),
            ..Default::default()
        },
        false,
    );
    reaction(
        &mut builder,
        "root/child",
        "work",
        ReactionOptions::default(),
        false,
    );
    reaction(
        &mut builder,
        "root/free",
        "work",
        ReactionOptions::default(),
        false,
    );
    let levels = compiled_levels(builder, |policies| {
        policies
            .get_mut(&ReactionId::new("root/body").unwrap())
            .unwrap()
            .deadline = Some(Deadline {
            relative_nanos: 5,
            on_miss: Miss::Handler(ReactionId::new("root/handler").unwrap()),
        });
        policies
            .get_mut(&ReactionId::new("root/handler").unwrap())
            .unwrap()
            .priority = 9;
    });
    assert_eq!(levels[&ReactionId::new("root/body").unwrap()], 0);
    assert_eq!(levels[&ReactionId::new("root/child/work").unwrap()], 1);
    assert_eq!(levels[&ReactionId::new("root/handler").unwrap()], 2);
    assert_eq!(levels[&ReactionId::new("root/free/work").unwrap()], 0);
}

#[test]
fn replacement_mode_does_not_prove_exclusion_for_an_unguarded_invocation() {
    let mut builder = fixture();
    reaction(
        &mut builder,
        "root",
        "body",
        ReactionOptions::default(),
        false,
    );
    reaction(
        &mut builder,
        "root",
        "handler",
        ReactionOptions {
            declaration_position: 1,
            mode: Some(ModeId::new("root/idle").unwrap()),
            ..Default::default()
        },
        true,
    );
    reaction(
        &mut builder,
        "root/child",
        "write",
        ReactionOptions::default(),
        true,
    );
    let levels = compiled_levels(builder, |policies| {
        policies
            .get_mut(&ReactionId::new("root/body").unwrap())
            .unwrap()
            .deadline = Some(Deadline {
            relative_nanos: 5,
            on_miss: Miss::Handler(ReactionId::new("root/handler").unwrap()),
        });
    });
    assert_eq!(levels[&ReactionId::new("root/body").unwrap()], 0);
    assert_eq!(levels[&ReactionId::new("root/child/write").unwrap()], 1);
    assert_eq!(levels[&ReactionId::new("root/handler").unwrap()], 1);
}

#[test]
fn shared_writer_order_follows_required_dataflow_before_identity() {
    let mut builder = fixture();
    builder
        .add_port(
            PortId::new("root/control").unwrap(),
            ReactorId::new("root").unwrap(),
            PortDirection::Output,
            None,
            1,
            None,
        )
        .unwrap();
    for (owner, control_flags) in [
        ("root/child", ReactionRelationFlags::USE),
        ("root/free", ReactionRelationFlags::EFFECT),
    ] {
        builder
            .add_reaction(
                ReactionId::new(format!("{owner}/write")).unwrap(),
                ReactorId::new(owner).unwrap(),
                [
                    ReactionRelation::new(
                        ReactionRelationTarget::Port(PortId::new("root/shared").unwrap()),
                        ReactionRelationFlags::EFFECT,
                        0,
                    ),
                    ReactionRelation::new(
                        ReactionRelationTarget::Port(PortId::new("root/control").unwrap()),
                        control_flags,
                        1,
                    ),
                ],
                ReactionOptions::default(),
            )
            .unwrap();
    }
    let levels = compiled_levels(builder, |_| {});
    assert_eq!(levels[&ReactionId::new("root/free/write").unwrap()], 0);
    assert_eq!(levels[&ReactionId::new("root/child/write").unwrap()], 1);
}

#[test]
fn required_cycle_diagnostics_remain_stable_under_reaction_reordering() {
    let mut builder = fixture();
    builder
        .add_reaction(
            ReactionId::new("root/z_read").unwrap(),
            ReactorId::new("root").unwrap(),
            [ReactionRelation::new(
                ReactionRelationTarget::Port(PortId::new("root/shared").unwrap()),
                ReactionRelationFlags::USE,
                0,
            )],
            ReactionOptions::default(),
        )
        .unwrap();
    reaction(
        &mut builder,
        "root",
        "a_write",
        ReactionOptions {
            declaration_position: 1,
            ..Default::default()
        },
        true,
    );
    let topology = builder.finish().unwrap();
    let policies = topology
        .reactions()
        .map(|(id, _)| (id.clone(), Policy::default()))
        .collect();
    let mut reactions = topology.reactions().collect::<Vec<_>>();
    let compile = |reactions: &[(&ReactionId, &Reaction)]| {
        levels(
            &topology,
            &StableEnclaveId::new("root").unwrap(),
            reactions,
            &canonical_port_representatives(&topology),
            Some(&policies),
        )
        .unwrap_err()
    };
    let original = compile(&reactions);
    reactions.reverse();
    assert!(matches!(original, CompileError::ReactionCycle { .. }));
    assert_eq!(original, compile(&reactions));
}
