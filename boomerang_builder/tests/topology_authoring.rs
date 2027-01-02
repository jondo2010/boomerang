use boomerang_builder::authoring::ReactorBuilder;
use boomerang_builder::compiler::*;

#[allow(dead_code)]
struct Payload(std::rc::Rc<()>); // Deliberately no runtime payload traits.
fn definition() -> ConfiguredComponent {
    let mut reactor = ReactorBuilder::new("test", "Pass").unwrap();
    reactor.input::<Payload>("in", "payload").unwrap();
    reactor.output::<Payload>("out", "payload").unwrap();
    reactor.resolve_with_bounds(Default::default()).unwrap()
}

fn install(
    app: &mut TopologyDraft,
    name: &str,
) -> (TopologyInput<Payload>, TopologyOutput<Payload>) {
    let ports = app.install(name, &definition()).unwrap().ports;
    (ports.input("in").unwrap(), ports.output("out").unwrap())
}

#[test]
fn typed_connections_preserve_canonical_ids_and_reject_foreign_handles() {
    let mut app = TopologyDraft::new("application/a/b").unwrap();
    let a = install(&mut app, "a");
    let b = install(&mut app, "b");
    app.connect(&a.1, &b.0).unwrap();
    let mut other = TopologyDraft::new("application/a/b").unwrap();
    let other_a = install(&mut other, "a");
    assert!(matches!(
        app.connect(&other_a.1, &b.0),
        Err(TopologyAuthoringError::ForeignHandle)
    ));
    assert!(matches!(
        app.connect_batch([
            PendingLink::connect(&b.1, &a.0),
            PendingLink::connect(&other_a.1, &b.0),
        ]),
        Err(TopologyAuthoringError::ForeignHandle)
    ));
    assert!(app.install("a", &definition()).is_err());
    let graph = app.finish_topology().unwrap();
    assert_eq!(graph.connections().count(), 1);
    assert_eq!(graph.components().count(), 2);
    assert_eq!(graph.actions().count(), 4);
    assert_eq!(
        graph.connections().next().unwrap().0.to_string(),
        "boundary/a%2Fout/b%2Fin/c0"
    );
}

#[test]
fn named_projection_preserves_declaration_keys_and_canonical_order() -> anyhow::Result<()> {
    let mut reactor = ReactorBuilder::new("SwitchPorts", "Switch")?;
    let output = reactor.output::<u32>("alarm", "u32")?;
    let value = reactor.input::<u32>("value", "u32")?;
    reactor.input::<u32>("limit", "u32")?;
    let component = reactor.resolve_with_bounds(Default::default())?;
    let mut draft = TopologyDraft::new("switches")?;
    let instance = draft.install("first", &component)?;
    let ports = &instance.ports;
    assert_eq!(
        ports.input::<u32>("value")?.id(),
        instance.input(&value)?.id()
    );
    assert_eq!(
        ports.output::<u32>("alarm")?.id(),
        instance.output(&output)?.id()
    );
    assert_eq!(
        ports
            .endpoints()
            .map(|(name, _, _)| name)
            .collect::<Vec<_>>(),
        ["limit", "value", "alarm"]
    );
    Ok(())
}

#[test]
fn port_handles_follow_the_definition_across_installations() -> anyhow::Result<()> {
    use boomerang_builder::{DescriptorBound::Known, DescriptorBounds};

    let mut relay = ReactorBuilder::new("RelayPorts", "Relay")?;
    relay.field(ReactorField::Timer("tick".into(), 0))?;
    let input = relay.input::<u32>("in", "u32")?;
    let output = relay.output::<u32>("out", "u32")?;
    let mut other = ReactorBuilder::new("RelayPorts", "Relay")?;
    let foreign = other.input::<u32>("in", "u32")?;
    assert!(matches!(
        relay
            .reaction("forward")
            .trigger(&foreign)
            .read(&input)
            .write(&output)
            .finish(),
        Err(DeclarationError::ForeignPort)
    ));
    relay
        .reaction("forward")
        .trigger(&input)
        .read(&input)
        .write(&output)
        .finish()?;
    let component = relay.resolve_with_bounds(DescriptorBounds {
        queue_capacity: Known(4),
        payload_bytes: Known(128),
        state_bytes: Known(128),
        scratch_bytes: Known(128),
    })?;
    let mut draft = TopologyDraft::new("relay")?;
    let first = draft.install("first", &component)?;
    let second = draft.install("second", &component)?;
    assert!(matches!(
        second.input(&foreign),
        Err(DeclarationError::ForeignPort)
    ));
    draft.connect(&first.output(&output)?, &second.input(&input)?)?;
    let app = draft.finish()?;
    let program = app.compile_host(None, None)?;
    let (image, _) = program.parts();
    assert_eq!(image.reactions().len(), 2);
    assert_eq!(image.ports().len(), 3);
    Ok(())
}

#[test]
fn failed_component_is_atomic_and_leaked_handles_stay_invalid() {
    let mut app = TopologyDraft::new("application/a").unwrap();
    let mut tree = ComponentTreeBuilder::default();
    tree.insert(None, "a", definition(), None, ()).unwrap();
    let mut leaked = None;
    assert!(app
        .install_tree(&tree, |ports| {
            leaked = Some(ports.output::<Payload>("out")?);
            ports.input::<u32>("in")
        })
        .is_err());
    let a = install(&mut app, "a");
    assert!(matches!(
        app.connect(leaked.as_ref().unwrap(), &a.0),
        Err(TopologyAuthoringError::ForeignHandle)
    ));
    let topology = app.finish_topology().unwrap();
    assert_eq!(topology.ports().count(), 2);
    assert_eq!(topology.components().count(), 1);
}
#[test]
fn invalid_names_and_finish_validation_are_returned() {
    assert!(matches!(
        TopologyDraft::new(""),
        Err(TopologyAuthoringError::InvalidStableId(_))
    ));
    let mut app = TopologyDraft::new("app").unwrap();
    assert!(matches!(
        app.install("", &definition()),
        Err(TopologyAuthoringError::InvalidStableId(_))
    ));
    let mut app = ApplicationTopologyBuilder::new("app").unwrap();
    app.add_enclave(
        StableEnclaveId::new("missing").unwrap(),
        ReactorId::new("missing").unwrap(),
    )
    .unwrap();
    assert!(matches!(
        app.finish(),
        Err(TopologyBuildError::MissingReference { .. })
    ));
}

#[test]
fn explicit_connection_semantics_preserve_delays_and_reject_foreign_handles() {
    use time::Duration;
    let mut app = TopologyDraft::new("application/a/b").unwrap();
    let a = install(&mut app, "a");
    let b = install(&mut app, "b");
    let logical = ConnectionSemantics::Logical {
        after: Some(Duration::milliseconds(1)),
    };
    let physical = ConnectionSemantics::Physical {
        after: Some(Duration::milliseconds(2)),
    };
    let mut other = TopologyDraft::new("application/a/b").unwrap();
    let foreign = install(&mut other, "a");
    for semantics in [logical, physical] {
        assert!(matches!(
            app.connect_with_semantics(&foreign.1, &b.0, semantics),
            Err(TopologyAuthoringError::ForeignHandle)
        ));
        assert!(matches!(
            app.connect_with_semantics(&a.1, &foreign.0, semantics),
            Err(TopologyAuthoringError::ForeignHandle)
        ));
        app.connect_with_semantics(&a.1, &b.0, semantics).unwrap();
    }
    let topology = app.finish_topology().unwrap();
    let connections = topology
        .connections()
        .map(|(id, connection)| (id.to_string(), connection.semantics()))
        .collect::<Vec<_>>();
    assert_eq!(
        connections,
        vec![
            ("boundary/a%2Fout/b%2Fin/c0".into(), logical),
            ("boundary/a%2Fout/b%2Fin/c1".into(), physical)
        ]
    );
}

#[test]
fn one_graph_supports_independent_placements() -> anyhow::Result<()> {
    let mut app = TopologyDraft::new("pair")?;
    let a = app.install("a", &definition())?;
    let b = app.install("b", &definition())?;
    app.connect(&a.ports.output::<Payload>("out")?, &b.ports.input("in")?)?;
    let graph = app.finish_topology()?;
    let mut other = TopologyDraft::new("pair")?;
    let foreign = other.install("a", &definition())?;
    let mut other_deployment = PlacementBuilder::new(&graph);
    let wrong = other_deployment.federate("host")?;
    let mut plan = PlacementBuilder::new(&graph);
    let host = plan.federate("host")?;
    assert!(plan.assign(&foreign, &host).is_err());
    assert!(plan.assign(&a, &wrong).is_err());
    plan.assign(&a, &host)?;
    assert!(plan.assign(&a, &host).is_err());
    assert!(plan.finish().is_err());

    for (explicit, distributed, enclaves, boundaries) in [
        (0, false, 1, 0),
        (1, false, 2, 0),
        (2, false, 1, 0),
        (0, true, 2, 1),
    ] {
        let mut plan = PlacementBuilder::new(&graph);
        let host = plan.federate("host")?;
        if explicit == 0 {
            plan.assign(&a, &host)?;
            let member = if distributed {
                plan.federate("peer")?
            } else {
                host
            };
            plan.assign(&b, &member)?;
        } else {
            let worker = plan.enclave(&host, "worker")?;
            assert!(plan.enclave(&host, "worker").is_err());
            plan.assign(&a, &worker)?;
            if explicit == 2 {
                plan.assign(&b, &worker)?;
            } else {
                plan.default_destination(&host)?;
            }
        }
        let placement = plan.finish()?;
        assert_eq!(placement.topology().enclaves().count(), enclaves);
        assert_eq!(placement.boundaries().count(), boundaries);
        assert_eq!(placement.local_member().is_none(), distributed);
        assert!(placement.topology().components().eq(graph.components()));
        assert!(placement.topology().ports().eq(graph.ports()));
        assert!(placement.topology().connections().eq(graph.connections()));
    }
    let mut reverse = PlacementBuilder::new(&graph);
    let host = reverse.federate("host")?;
    reverse.assign(&b, &host)?;
    reverse.assign(&a, &host)?;
    let reverse = reverse.finish()?;
    let implicit = PlacementBuilder::local(&graph)?;
    assert_eq!(implicit.topology(), reverse.topology());
    assert_eq!(implicit.assignments(), reverse.assignments());
    assert_eq!(graph.enclaves().count(), 0);
    Ok(())
}

#[test]
fn failed_tree_cannot_authorize_links_between_two_leaked_handles() -> anyhow::Result<()> {
    let mut draft = TopologyDraft::new("app")?;
    let mut tree = ComponentTreeBuilder::default();
    tree.insert(None, "a", definition(), None, ())?;
    let mut leaked = None;
    assert!(draft
        .install_tree(&tree, |ports| {
            leaked = Some((
                ports.input::<Payload>("in")?,
                ports.output::<Payload>("out")?,
            ));
            ports.input::<u32>("in")
        })
        .is_err());
    let (input, output) = leaked.unwrap();
    assert!(matches!(
        draft.connect(&output, &input),
        Err(TopologyAuthoringError::ForeignHandle)
    ));
    Ok(())
}

fn imported_channels(indices: impl IntoIterator<Item = usize>) -> ReactorDeclaration {
    let fields = indices
        .into_iter()
        .flat_map(|i| {
            [
                ReactorField::Input(
                    format!("channels[{i}].value"),
                    PayloadSchema {
                        key: "u32",
                        local: std::any::TypeId::of::<u32>(),
                    },
                ),
                ReactorField::Output(
                    format!("channels[{i}].alarm"),
                    PayloadSchema {
                        key: "bool",
                        local: std::any::TypeId::of::<bool>(),
                    },
                ),
            ]
        })
        .collect();
    ReactorDeclaration {
        contract: "RackPorts".into(),
        implementation: "Rack".into(),
        fields,
        reactions: vec![],
    }
}

#[test]
fn deferred_bank_requires_a_complete_path_segment() {
    for path in ["other.input", "database.input"] {
        let mut fields = deferred::InterfaceFields::default();
        let result = fields.bank("data", 2, |shape| {
            shape.push(ReactorField::Input(
                path.into(),
                PayloadSchema {
                    key: "payload",
                    local: std::any::TypeId::of::<Payload>(),
                },
            ));
            Ok(())
        });
        assert!(matches!(result, Err(DeclarationError::Port(name)) if name == path));
    }
}

#[test]
fn grouped_bank_rejects_missing_indices() {
    assert!(matches!(
        imported_channels([0, 2]).resolve(),
        Err(DeclarationError::Port(_))
    ));
}

#[test]
fn imported_port_groups_project_in_numeric_order() -> anyhow::Result<()> {
    let mut draft = TopologyDraft::new("assembly")?;
    let root = draft.install("main", &imported_channels((0..12).rev()).resolve()?)?;
    let channels = root.ports.view().field("channels").members();
    assert_eq!(channels.len(), 12);
    for (i, member) in channels.enumerate() {
        assert_eq!(
            member.field("value").input::<u32>()?.id(),
            root.ports
                .input::<u32>(&format!("channels[{i}].value"))?
                .id()
        );
        assert_eq!(
            member.field("alarm").output::<bool>()?.id(),
            root.ports
                .output::<bool>(&format!("channels[{i}].alarm"))?
                .id()
        );
    }
    draft.finish()?;
    Ok(())
}

#[test]
fn child_banks_project_in_numeric_order() -> anyhow::Result<()> {
    let mut parent = ReactorBuilder::new("RackPorts", "Rack")?;
    let workers = parent.child_bank("workers", 12)?;
    let foreign = ReactorBuilder::new("RackPorts", "Rack")?.child_bank("workers", 12)?;
    let parent = parent.resolve_with_bounds(Default::default())?;
    let worker = ReactorBuilder::new("Empty", "Worker")?.resolve_with_bounds(Default::default())?;
    let mut tree = ComponentTreeBuilder::default();
    let root = tree.insert(None, "main", &parent, None, ())?;
    assert!(matches!(
        tree.insert_child(&root, &foreign[0], &worker, None, ()),
        Err(TopologyAuthoringError::ForeignHandle)
    ));
    let mut other = ComponentTreeBuilder::default();
    assert!(matches!(
        other.insert_child(&root, &workers[0], &worker, None, ()),
        Err(TopologyAuthoringError::ForeignHandle)
    ));
    for i in (0..12).rev() {
        tree.insert_child(&root, &workers[i], &worker, None, ())?;
    }
    let mut draft = TopologyDraft::new("assembly")?;
    let (_, directory) = draft.install_tree(&tree, |_| Ok(()))?;
    let root = directory.view("main").unwrap();
    let workers = root
        .bank("workers")
        .map(|v| v.instance().id().to_string())
        .collect::<Vec<_>>();
    assert_eq!(
        workers,
        (0..12)
            .map(|i| format!("main/workers/#b{i}"))
            .collect::<Vec<_>>()
    );
    draft.finish()?;
    Ok(())
}

#[test]
fn typed_banks_compile_as_two_ordered_callback_arguments() -> anyhow::Result<()> {
    use boomerang_builder::{DescriptorBound, DescriptorBounds};
    let mut reactor = ReactorBuilder::new("Samples", "Process")?;
    assert!(matches!(
        reactor.input_bank::<u32>("samples", "u32", 0),
        Err(DeclarationError::InvalidBank(_))
    ));
    let samples = reactor.input_bank::<u32>("samples", "u32", 12)?;
    let results = reactor.output_bank::<bool>("results", "bool", 12)?;
    let mut foreign = ReactorBuilder::new("Other", "Foreign")?;
    assert!(matches!(
        foreign.reaction("bad").trigger_bank(&samples).finish(),
        Err(DeclarationError::ForeignPort)
    ));
    reactor
        .reaction("process")
        .trigger_bank(&samples)
        .read_bank(&samples)
        .write_bank(&results)
        .finish()?;
    let component = reactor.resolve_with_bounds(DescriptorBounds {
        queue_capacity: DescriptorBound::Known(32),
        payload_bytes: DescriptorBound::Known(512),
        state_bytes: DescriptorBound::Known(128),
        scratch_bytes: DescriptorBound::Known(128),
    })?;
    let mut draft = TopologyDraft::new("test")?;
    let instance = draft.install("main", &component)?;
    assert_eq!(
        instance.input(&samples[10])?.id(),
        instance.ports.input::<u32>("samples[10]")?.id()
    );
    assert_eq!(
        instance.output(&results[11])?.id(),
        instance.ports.output::<bool>("results[11]")?.id()
    );
    let program = draft.finish()?.compile_host(None, None)?;
    let (image, _) = program.parts();
    let callback = image
        .authored_callback(image.reactions().keys().next().unwrap())
        .unwrap();
    assert_eq!(callback.layout.parameters.len(), 2);
    for (parameter, name) in callback
        .layout
        .parameters
        .iter()
        .zip(["samples", "results"])
    {
        assert_eq!(parameter.path.as_ref(), name);
        assert_eq!(parameter.members.len(), 12);
        for (index, (path, _)) in parameter.members.iter().enumerate() {
            assert_eq!(path.as_ref(), format!("{name}[{index}]"));
        }
    }
    Ok(())
}

#[test]
fn incomplete_tree_rejects_missing_children_before_wiring_and_allows_retry() -> anyhow::Result<()> {
    let mut parent = ReactorBuilder::new("RackPorts", "Rack")?;
    let sensor = parent.child("sensor")?;
    let workers = parent.child_bank("workers", 2)?;
    let parent = parent.resolve_with_bounds(Default::default())?;
    let leaf = ReactorBuilder::new("Empty", "Worker")?.resolve_with_bounds(Default::default())?;
    let mut draft = TopologyDraft::new("assembly")?;
    let mut tree = ComponentTreeBuilder::default();
    assert!(draft.install("main", &parent).is_err());
    let root = tree.insert(
        None,
        "main",
        &parent,
        Some(|view| {
            assert!(view.child("sensor").is_some());
            assert_eq!(view.bank("workers").count(), 2);
            Ok(vec![])
        }),
        (),
    )?;
    tree.insert_child(&root, &workers[1], &leaf, None, ())?;
    assert!(draft.install_tree(&tree, |_| Ok(())).is_err());
    tree.insert_child(&root, &sensor, &leaf, None, ())?;
    assert!(draft.install_tree(&tree, |_| Ok(())).is_err());
    tree.insert_child(&root, &workers[0], &leaf, None, ())?;
    draft.install_tree(&tree, |_| Ok(()))?;
    draft.finish()?;
    Ok(())
}
