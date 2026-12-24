//! Compiler-derived reader projections exercised through real route admission.
use super::*;
use boomerang_builder::{
    compiler, ComponentDescriptor, DescriptorBound, DescriptorBounds, PortSlot, PortSlotId,
    ReactionSlot, ReactionSlotId, ReactorSlot, ReactorSlotId, COMPONENT_DESCRIPTOR_MACRO_ABI,
};
use std::string::ToString;
use std::{vec, vec::Vec};

fn compiled() -> (
    compiler::OwnedCompiledDeployment,
    Vec<compiler::local::OwnedLocalSchedule>,
) {
    use compiler::*;
    let mut draft = TopologyDraft::new("route-readers").unwrap();
    let topology = draft.records();
    let mut bindings = vec![];
    let mut placements = vec![];
    for name in ["source", "sink"] {
        let component = ComponentInstanceId::new(name).unwrap();
        let reactor = ReactorId::new(name).unwrap();
        let enclave = StableEnclaveId::new(name).unwrap();
        let group = PlacementGroupId::new(name).unwrap();
        topology
            .add_component(ComponentInstance::new(name, "node.v1", 1).unwrap())
            .unwrap();
        topology.add_placement_group(group.clone(), None).unwrap();
        topology
            .add_reactor(Reactor::placed(
                reactor.clone(),
                component.clone(),
                None,
                None,
                enclave.clone(),
                Some(group.clone()),
                None,
            ))
            .unwrap();
        topology.add_enclave(enclave, reactor.clone()).unwrap();
        for (position, port) in ["input", "middle", "output"].into_iter().enumerate() {
            topology
                .add_port(
                    PortId::new(std::format!("{name}/{port}")).unwrap(),
                    reactor.clone(),
                    if port == "input" {
                        PortDirection::Input
                    } else {
                        PortDirection::Output
                    },
                    None,
                    position as u32,
                    None,
                )
                .unwrap();
        }
        let reactions: &[(&str, Option<&str>, Option<&str>)] = if name == "source" {
            &[("a_read", None, Some("output"))]
        } else {
            &[
                ("a_read", Some("input"), Some("middle")),
                ("b_forward", Some("middle"), Some("output")),
                ("z_isolated", None, None),
            ]
        };
        for (position, (reaction, input, output)) in reactions.iter().enumerate() {
            let timer = ActionId::new(std::format!("{name}/{reaction}_timer")).unwrap();
            topology
                .add_action(
                    timer.clone(),
                    reactor.clone(),
                    ActionKind::Timer {
                        offset: Some(Duration::from_nanos(7).try_into().unwrap()),
                        period: None,
                    },
                    position as u32,
                    None,
                )
                .unwrap();
            let mut relations = vec![ReactionRelation::new(
                ReactionRelationTarget::Action(timer.clone()),
                ReactionRelationFlags::TRIGGER | ReactionRelationFlags::USE,
                0,
            )];
            for (port, flags, position) in [
                (input, ReactionRelationFlags::USE, 0),
                (
                    output,
                    ReactionRelationFlags::EFFECT,
                    u32::from(input.is_some()),
                ),
            ] {
                if let Some(port) = port {
                    relations.push(ReactionRelation::new(
                        ReactionRelationTarget::Port(
                            PortId::new(std::format!("{name}/{port}")).unwrap(),
                        ),
                        flags,
                        position,
                    ));
                }
            }
            topology
                .add_reaction(
                    ReactionId::new(std::format!("{name}/{reaction}")).unwrap(),
                    reactor.clone(),
                    relations,
                    ReactionOptions {
                        declaration_position: u32::try_from(position).unwrap(),
                        ..Default::default()
                    },
                )
                .unwrap();
        }
        bindings.push(ImplementationBinding::new(
            component,
            ImplementationId::new("node").unwrap(),
        ));
        placements.push(PlacementAssignment::new(
            group,
            FederateId::new("host").unwrap(),
        ));
    }
    for (boundary, from, to) in [
        ("in", "source/output", "sink/input"),
        ("out", "sink/output", "source/input"),
    ] {
        topology
            .add_connection(
                BoundaryId::new(boundary).unwrap(),
                PortId::new(from).unwrap(),
                PortId::new(to).unwrap(),
                ConnectionSemantics::Logical { after: None },
            )
            .unwrap();
    }
    let reactor = ReactorSlotId::new("Node").unwrap();
    let descriptor = ComponentDescriptor::try_new(
        "node.v1".parse().unwrap(),
        1,
        COMPONENT_DESCRIPTOR_MACRO_ABI,
        vec![ReactorSlot {
            id: reactor.clone(),
            parent: None,
            capabilities: None,
        }],
        ["input", "middle", "output"]
            .into_iter()
            .map(|name| PortSlot {
                id: PortSlotId::new(std::format!("Node/{name}")).unwrap(),
                reactor: reactor.clone(),
                direction: if name == "input" {
                    PortDirection::Input
                } else {
                    PortDirection::Output
                },
            })
            .collect(),
        vec![],
        ["a_read", "b_forward", "z_isolated"]
            .into_iter()
            .enumerate()
            .map(|(position, name)| ReactionSlot {
                declaration_position: u32::try_from(position).unwrap(),
                id: ReactionSlotId::new(std::format!("Node/{name}")).unwrap(),
                reactor: reactor.clone(),
                external_effect: false,
            })
            .collect(),
        vec![],
        vec![],
        vec![],
        vec![],
        vec![],
        vec![],
        DescriptorBounds {
            queue_capacity: DescriptorBound::Known(8),
            scratch_bytes: DescriptorBound::Known(64),
            payload_bytes: DescriptorBound::Known(32),
            state_bytes: DescriptorBound::Known(0),
        },
    )
    .unwrap();
    ResolvedDeployment::new(
        draft.finish().unwrap(),
        [(ImplementationId::new("node").unwrap(), descriptor)]
            .into_iter()
            .collect(),
        bindings,
        placements,
        vec![FederateConfig::new(
            FederateId::new("host").unwrap(),
            TargetTriple::new("x86_64-unknown-linux-gnu").unwrap(),
            RuntimeBackendId::new("native").unwrap(),
            RecoveryPolicy::FailStop,
        )],
        CoordinationSelection::Local,
        vec![],
    )
    .unwrap()
    .lower_portable(&local_options())
    .unwrap()
}

fn local_options() -> compiler::local::PortableOptions {
    compiler::local::PortableOptions {
        admissions: 2,
        active_invocations: 1,
        commands_per_invocation: 2,
        work_per_turn: 1,
        ..Default::default()
    }
}

struct Registry<'v, 'i>(&'v EnclaveImageView<'i>, &'v EnclaveImageView<'i>);
impl BindingRegistry for Registry<'_, '_> {
    fn kind(&self, slot: BindingSlotIndex) -> Option<BindingKind> {
        self.0.required_bindings().get(slot).map(|row| row.kind())
    }
    fn route(&self, key: RouteIndex) -> Option<RouteBinding<'_>> {
        let local = &self.0.routes()[key];
        let (peer, _) = self
            .1
            .routes()
            .iter()
            .find(|(_, row)| row.boundary() == local.boundary())?;
        RouteBinding::new::<u32, u32>(self.1, peer)
    }
}

#[test]
fn compiler_derived_non_trigger_reader_waits_for_delayed_same_tag_publication() {
    let (deployment, companions) = compiled();
    let member = |name: &str| {
        deployment
            .enclaves()
            .values()
            .zip(&companions)
            .find(|(enclave, _)| enclave.id().to_string() == name)
            .unwrap()
    };
    let (source, source_local) = member("source");
    let (sink, local) = member("sink");
    source
        .with_view(|peer| {
            let source_image = LocalScheduleView::new(peer.reborrow(), source_local.image())
                .unwrap()
                .with_routes(source_local.route_image())
                .unwrap();
            assert_eq!(
                source_image.route_reactions(RouteIndex::new(0)),
                &[ReactionIndex::new(0)]
            );
            assert!(source_image.route_reactions(RouteIndex::new(1)).is_empty());

            sink.with_view(|view| {
                let registry = Registry(&view, &peer);
                let image = LocalScheduleView::new(view.reborrow(), local.image())
                    .unwrap()
                    .with_routes(local.route_image())
                    .unwrap();
                assert!(image.enclave().port_triggers(PortIndex::new(0)).is_empty());
                assert_eq!(
                    image.route_upstream(RouteIndex::new(1)),
                    &[RouteIndex::new(0)]
                );
                assert_eq!(
                    image.route_reactions(RouteIndex::new(1)),
                    &[ReactionIndex::new(0), ReactionIndex::new(1)]
                );
                let (mut machine, mut gate) = route_machine::<2>(image, &registry);
                let signal = DeterministicSignal::default();
                let mut values = values::<8>();
                let mut observations = vec![];
                enum Arrival {
                    Neither,
                    Payload,
                    Progress,
                }
                for arrival in [Arrival::Neither, Arrival::Payload, Arrival::Progress] {
                    if matches!(arrival, Arrival::Payload) {
                        submit_logical(
                            &mut gate,
                            &signal,
                            RouteIndex::new(0),
                            1,
                            Tag::new(Duration::from_nanos(7), 0),
                            17,
                        )
                        .unwrap();
                    } else if matches!(arrival, Arrival::Progress) {
                        publish_progress(
                            &mut gate,
                            &signal,
                            RouteIndex::new(0),
                            2,
                            RouteProgress::Earliest(Tag::new(Duration::from_nanos(8), 0)),
                        )
                        .unwrap();
                    }
                    for _ in 0..1000 {
                        if machine.can_transfer_ingress() {
                            if let Some(claim) = Claim::take(&mut gate, &signal).unwrap() {
                                claim.transfer(&mut machine, &mut values).unwrap();
                            }
                        }
                        match machine.advance(&mut gate).unwrap() {
                            Transition::Dispatch(invocation) => {
                                let key = invocation.reaction();
                                let value = if key == ReactionIndex::new(2) {
                                    None
                                } else {
                                    let port = if key == ReactionIndex::new(0) {
                                        PortIndex::new(0)
                                    } else {
                                        PortIndex::new(1)
                                    };
                                    machine
                                        .port_value(port)
                                        .map(|handle| *values.get(handle).unwrap())
                                };
                                observations.push((key.as_u32(), value));
                                let mut commands = [if key == ReactionIndex::new(0) {
                                    value.map(|value| Command::SetPort {
                                        port: PortIndex::new(1),
                                        payload: values.insert(value).unwrap(),
                                    })
                                } else {
                                    None
                                }];
                                machine.complete(invocation, body(&mut commands)).unwrap();
                            }
                            Transition::Release(handle) => {
                                values.take(handle).unwrap();
                            }
                            Transition::Publish(ticket) => {
                                machine.accept_publication(ticket).unwrap();
                            }
                            Transition::Pending(_) => break,
                            _ => {}
                        }
                    }
                    if !matches!(arrival, Arrival::Progress) {
                        assert_eq!(observations, [(2, None)]);
                    }
                }
                assert_eq!(observations, [(2, None), (0, Some(17)), (1, Some(17))]);
            })
            .unwrap()
        })
        .unwrap();
}
