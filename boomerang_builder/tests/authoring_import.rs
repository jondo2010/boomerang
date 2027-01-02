use boomerang_builder::{
    compiler::{local::PortableOptions, *},
    DescriptorBound::Known,
    DescriptorBounds,
};

fn gain(offset: u64) -> ReactorDeclaration {
    ReactorDeclaration {
        contract: "GainPorts".into(),
        implementation: "Gain".into(),
        fields: vec![
            ReactorField::Input(
                "input".into(),
                PayloadSchema {
                    key: "test/v1",
                    local: std::any::TypeId::of::<u32>(),
                },
            ),
            ReactorField::Output(
                "output".into(),
                PayloadSchema {
                    key: "test/v1",
                    local: std::any::TypeId::of::<u32>(),
                },
            ),
            ReactorField::Timer("tick".into(), offset),
        ],
        reactions: vec![
            ReactionDeclaration {
                deadline: None,
                external_effect: None,
                mode: None,
                mutable: false,
                name: "scale".into(),
                triggers: vec![ReactionTrigger::Field("input".into())],
                arguments: vec![
                    ReactionArgument::Write("output".into()),
                    ReactionArgument::Read("input".into()),
                ],
                priority: 7,
            },
            ReactionDeclaration {
                deadline: None,
                external_effect: None,
                mode: None,
                mutable: false,
                name: "observe".into(),
                triggers: vec![
                    ReactionTrigger::Field("tick".into()),
                    ReactionTrigger::Shutdown,
                ],
                arguments: vec![],
                priority: 3,
            },
        ],
    }
}

#[test]
fn ambiguous_tree_leaves_both_roots_available_for_installation() -> anyhow::Result<()> {
    let mut draft = TopologyDraft::new("pair")?;
    let component = gain(5).resolve()?;
    let mut tree = ComponentTreeBuilder::default();
    tree.insert(None, "second", &component, None, ())?;
    tree.insert(None, "first", &component, None, ())?;
    assert!(matches!(
        draft.install_tree(&tree, |_| Ok(())),
        Err(TopologyAuthoringError::Wiring(_))
    ));
    draft.install("first", &component)?;
    draft.install("second", &component)?;
    Ok(())
}

#[test]
fn failed_projection_does_not_reserve_the_instance_or_implementation_bounds() -> anyhow::Result<()>
{
    let mut draft = TopologyDraft::new("projection")?;
    let first = gain(5).resolve()?;
    let mut leaked = None;
    let mut tree = ComponentTreeBuilder::default();
    tree.insert(None, "gain", first, None, ())?;
    let result = draft.install_tree(&tree, |ports| {
        leaked = Some(ports.output::<u32>("output")?);
        ports.input::<bool>("input")
    });
    assert!(matches!(result, Err(TopologyAuthoringError::Interface(_))));

    // A leaked catalog entry rejects different bounds even when the component ID is reusable.
    let retry = gain(5).resolve_with_bounds(DescriptorBounds {
        state_bytes: Known(16),
        ..Default::default()
    })?;
    let mut tree = ComponentTreeBuilder::default();
    tree.insert(None, "gain", retry, None, ())?;
    let (accepted, _) = draft.install_tree(&tree, |ports| ports.input::<u32>("input"))?;
    // Reusing the same stable path must not revive a handle from the rejected projection.
    assert!(matches!(
        draft.connect(&leaked.unwrap(), &accepted.ports),
        Err(TopologyAuthoringError::ForeignHandle)
    ));
    let boomerang_builder::authoring::AuthoredApplication {
        topology: graph,
        catalog,
        selections: bindings,
        ..
    } = draft.finish()?;
    ResolvedDeployment::local(
        &graph,
        catalog,
        bindings,
        TargetTriple::new("x86_64-unknown-linux-gnu")?,
    )?;
    Ok(())
}

fn deployment(export: ReactorDeclaration) -> anyhow::Result<ResolvedDeployment> {
    let mut topology = TopologyDraft::new("pair")?;
    let gain = gain(5).resolve()?;
    let a = topology.install("first", &gain)?.ports;
    let b = topology.install("second", &gain)?.ports;
    topology.connect(&a.output::<u32>("output")?, &b.input::<u32>("input")?)?;
    let export = export.resolve_with_bounds(DescriptorBounds {
        queue_capacity: Known(4),
        payload_bytes: Known(64),
        state_bytes: Known(16),
        scratch_bytes: Known(64),
    })?;
    let implementation = ImplementationId::new("Gain")?;
    Ok(ResolvedDeployment::local(
        &topology.finish_topology()?,
        [(implementation.clone(), export.descriptor().clone())].into(),
        ["first", "second"].map(|instance| {
            ImplementationBinding::new(
                ComponentInstanceId::new(instance).unwrap(),
                implementation.clone(),
            )
        }),
        TargetTriple::new("x86_64-unknown-linux-gnu")?,
    )?)
}

#[test]
fn shared_implementation_preserves_instance_slots_and_parameter_order() -> anyhow::Result<()> {
    let (image, schedules) = deployment(gain(5))?.lower_portable(&PortableOptions::default())?;
    let enclave = image.enclaves().values().next().unwrap();
    let mut pairs = Vec::new();
    for (key, policy) in enclave.reactions().keys().zip(&schedules[0].reactions) {
        let callback = enclave.authored_callback(key).unwrap();
        let args = callback.arguments;
        match args {
            [CallbackArgument::Output(y), CallbackArgument::Input(x)] => {
                assert_eq!(callback.method.name, "scale");
                let layout = callback.layout;
                assert_eq!(
                    layout.instance,
                    usize::from(callback.component.to_string() == "second")
                );
                assert_eq!(layout.parameters[0].port, Some(*y));
                assert_eq!(layout.parameters[1].port, Some(*x));
                assert_eq!(policy.priority, 7);
                if pairs.is_empty() {
                    let reaction = callback.method;
                    for invalid in [
                        vec![args[0]],
                        vec![args[1], args[0]],
                        vec![args[0], args[1], args[0]],
                    ] {
                        assert!(matches!(
                            reaction.bind_arguments(&invalid),
                            Err(DeclarationError::Layout(..))
                        ));
                    }
                }
                pairs.push((*y, *x));
            }
            [] => {
                assert_eq!(callback.method.name, "observe");
                assert_eq!(policy.priority, 3);
            }
            _ => panic!("unexpected callback arguments {args:?}"),
        }
    }
    assert_eq!(enclave.callback_arguments().len(), 4);
    assert_eq!(pairs.len(), 2);
    assert_ne!(pairs[0].0, pairs[1].0);
    assert_ne!(pairs[0].1, pairs[1].1);
    Ok(())
}

#[test]
fn configured_offsets_share_code_but_require_matching_exports() -> anyhow::Result<()> {
    let bounds = DescriptorBounds {
        queue_capacity: Known(4),
        payload_bytes: Known(64),
        state_bytes: Known(16),
        scratch_bytes: Known(64),
    };
    let mut graph = TopologyDraft::new("pair")?;
    let first = gain(5).resolve_with_bounds(bounds)?;
    let second = gain(6).resolve_with_bounds(bounds)?;
    graph.install("first", &first)?;
    graph.install("second", &second)?;
    let graph = graph.finish_topology()?;
    let resolve = |export: &ConfiguredComponent| -> anyhow::Result<ResolvedDeployment> {
        let mut selected = TopologyDraft::new("pair")?;
        selected.install("first", export)?;
        selected.install("second", &second)?;
        let app = selected.finish()?;
        assert_eq!(app.catalog.len(), 1);
        Ok(ResolvedDeployment::local(
            &graph,
            app.catalog,
            app.selections,
            TargetTriple::new("x86_64-unknown-linux-gnu")?,
        )?)
    };
    let options = PortableOptions::default();
    assert!(matches!(
        resolve(&second)?.lower_portable(&options),
        Err(CompileError::InvalidDeployment { .. })
    ));
    let (image, _) = resolve(&first)?.lower_portable(&options)?;
    let enclave = image.enclaves().values().next().unwrap();
    enclave.with_image(|image| {
        let offsets = image
            .timer_startup_actions
            .iter()
            .map(|action| action.logical_delay_nanos())
            .collect::<Vec<_>>();
        assert_eq!(offsets, [5, 6]);
    });
    let declarations = enclave
        .reactor_declarations()
        .map(|(id, d, _)| (id.to_string(), d.clone()))
        .collect::<Vec<_>>();
    assert_eq!(
        declarations,
        [("first".into(), gain(5)), ("second".into(), gain(6))]
    );
    Ok(())
}

#[test]
fn rejects_mismatched_exports_before_execution() -> anyhow::Result<()> {
    let mut no_write = gain(5);
    no_write.reactions[0].arguments.remove(0);
    for export in [gain(6), no_write] {
        let result = deployment(export)?.lower_portable(&PortableOptions::default());
        assert!(matches!(
            result,
            Err(CompileError::InvalidDeployment { .. })
        ));
    }
    Ok(())
}

#[test]
fn transition_requires_one_group_and_one_destination_per_reaction() {
    let mut declaration = gain(5);
    let transition = ReactionArgument::Transition("b".into(), ModeTransitionKind::Reset);
    declaration.reactions[0].arguments.push(transition);
    assert!(matches!(
        declaration.clone().resolve(),
        Err(DeclarationError::Modes(_))
    ));

    declaration
        .fields
        .push(ReactorField::Modes("modes".into(), "a".into()));
    declaration.reactions[0]
        .arguments
        .push(ReactionArgument::Transition(
            "a".into(),
            ModeTransitionKind::History,
        ));
    assert!(matches!(
        declaration.resolve(),
        Err(DeclarationError::Modes(_))
    ));
}

#[test]
fn rejects_invalid_port_access_during_import() {
    for invalid in [
        ReactionArgument::Write("input".into()),
        ReactionArgument::Read("tick".into()),
        ReactionArgument::Read("absent".into()),
        ReactionArgument::Write("output".into()),
    ] {
        let mut declaration = gain(5);
        declaration.reactions[0].arguments.push(invalid);
        assert!(matches!(
            declaration.resolve(),
            Err(DeclarationError::Access { reaction, .. }) if reaction == "scale"
        ));
    }
}

#[cfg(feature = "descriptor-fingerprint")]
#[test]
fn configured_fingerprint_preserves_timing_and_implementation_identity_preserves_abi(
) -> anyhow::Result<()> {
    let baseline = gain(5).resolve()?;
    let mut reversed = gain(5);
    reversed.reactions[0].arguments.reverse();
    let mut optional = gain(5);
    optional.reactions[0].arguments[1] = ReactionArgument::OptionalRead("input".into());
    let mut stop = gain(5);
    stop.reactions[0].arguments.push(ReactionArgument::Stop);
    let mut receiver = gain(5);
    receiver.reactions[0].mutable = true;
    let mut payload = gain(5);
    for field in &mut payload.fields {
        if let ReactorField::Input(_, schema) | ReactorField::Output(_, schema) = field {
            schema.key = "test/v2";
        }
    }
    let offset = gain(6).resolve()?;
    assert_eq!(
        baseline.descriptor().implementation_fingerprint(),
        offset.descriptor().implementation_fingerprint()
    );
    assert_ne!(
        baseline.descriptor().fingerprint(),
        offset.descriptor().fingerprint()
    );
    for changed in [reversed, optional, stop, receiver, payload] {
        let changed = changed.resolve()?;
        assert_eq!(
            baseline.descriptor().contract_id(),
            changed.descriptor().contract_id()
        );
        assert_eq!(
            baseline.descriptor().contract_version(),
            changed.descriptor().contract_version()
        );
        assert_ne!(
            baseline.descriptor().implementation_fingerprint(),
            changed.descriptor().implementation_fingerprint()
        );
        assert_ne!(
            baseline.descriptor().fingerprint(),
            changed.descriptor().fingerprint()
        );
    }
    Ok(())
}

#[test]
fn lifecycle_names_cannot_alias_one_shot_timers() {
    for reserved in ["startup", "shutdown"] {
        let mut declaration = gain(5);
        declaration
            .fields
            .push(ReactorField::Timer(reserved.into(), 17));
        assert!(
            matches!(declaration.resolve(),Err(DeclarationError::DuplicateField(name)) if name==reserved)
        );
    }
}

#[test]
fn reject_wrong_handle_types_and_conflicting_payload_contracts() -> anyhow::Result<()> {
    for conflict in [
        PayloadSchema {
            key: "test/v1",
            local: std::any::TypeId::of::<i32>(),
        },
        PayloadSchema {
            key: "test/v2",
            local: std::any::TypeId::of::<u32>(),
        },
    ] {
        let mut declaration = gain(5);
        declaration.fields[1] = ReactorField::Output("output".into(), conflict);
        let mut topology = TopologyDraft::new("invalid")?;
        let ports = topology.install("gain", &declaration.resolve()?)?.ports;
        assert!(matches!(
            ports.input::<i32>("input"),
            Err(DeclarationError::Port(_))
        ));
        assert!(topology
            .finish_topology()
            .unwrap_err()
            .to_string()
            .contains("inconsistent payload schema"));
    }
    Ok(())
}

#[test]
fn direct_child_inherits_placement_and_rejects_a_split() -> anyhow::Result<()> {
    let mut declaration = gain(5);
    let schema = declaration.fields[0].schema().unwrap();
    declaration.fields.extend([
        ReactorField::Child("inner".into()),
        ReactorField::ChildInput("inner.input".into(), schema),
        ReactorField::ChildOutput("inner.output".into(), schema),
    ]);
    let mut graph = TopologyDraft::new("parent")?;
    declaration.implementation = "Parent".into();
    let mut tree = ComponentTreeBuilder::default();
    let outer = tree.insert(None, "outer", declaration.resolve()?, None, ())?;
    tree.insert(Some(&outer), "inner", gain(6).resolve()?, None, ())?;
    let (parent, instances) = graph.install_tree(&tree, |_| Ok(()))?;
    let child = instances.get("outer/inner").unwrap();
    let graph = graph.finish_topology()?;
    let mut builder = PlacementBuilder::new(&graph);
    let host = builder.federate("host")?;
    let worker = builder.enclave(&host, "worker")?;
    builder.assign(&parent, &worker)?;
    builder.assign(child, &host)?;
    assert!(builder.finish().is_err());
    let local = PlacementBuilder::local(&graph)?;
    assert_eq!(local.topology().reactors().count(), 2);
    assert_eq!(local.topology().enclaves().count(), 1);
    Ok(())
}

#[test]
fn deadline_replaces_body_with_distinct_handler_arguments() -> anyhow::Result<()> {
    use boomerang_runtime_types::image::DeadlineMissImage;
    let mut declaration = gain(5);
    let [body, handler] = declaration.reactions.as_mut_slice() else {
        unreachable!()
    };
    body.deadline = Some((
        13,
        boomerang_runtime_types::image::DeadlineMiss::Handler(handler.name.clone()),
    ));
    body.arguments.clear();
    handler.triggers.clear();
    handler.external_effect = Some(boomerang_runtime_types::image::EffectContract::Supervised);
    handler.arguments = vec![
        ReactionArgument::OptionalRead("input".into()),
        ReactionArgument::Write("output".into()),
    ];
    let component = declaration.resolve_with_bounds(DescriptorBounds {
        queue_capacity: Known(4),
        payload_bytes: Known(64),
        state_bytes: Known(16),
        scratch_bytes: Known(64),
    })?;
    let mut graph = TopologyDraft::new("control")?;
    graph.install("node", &component)?;
    let app = graph.finish()?;
    let deployment = ResolvedDeployment::local(
        &app.topology,
        app.catalog,
        app.selections,
        TargetTriple::new("x86_64-unknown-linux-gnu")?,
    )?;
    let (image, schedules) = deployment.lower_portable(&PortableOptions::default())?;
    let enclave = image.enclaves().values().next().unwrap();
    let schedule = schedules[0].image();
    let deadlines = schedule
        .reactions
        .values()
        .filter_map(|p| p.deadline.as_ref())
        .collect::<Vec<_>>();
    assert_eq!(deadlines.len(), 1);
    assert_eq!(deadlines[0].relative_nanos, 13);
    let DeadlineMissImage::Handler(key) = deadlines[0].on_miss else {
        panic!("missing handler")
    };
    assert!(matches!(
        enclave.callback_arguments()[key.as_u32() as usize].as_slice(),
        [CallbackArgument::Input(_), CallbackArgument::Output(_)]
    ));
    assert_eq!(
        enclave.reactions()[key].effect_contract(),
        Some(boomerang_runtime_types::image::EffectContract::Supervised)
    );
    Ok(())
}

#[test]
fn compatible_override_preserves_the_frozen_instance() -> anyhow::Result<()> {
    let bounds = DescriptorBounds {
        queue_capacity: Known(4),
        payload_bytes: Known(64),
        state_bytes: Known(16),
        scratch_bytes: Known(64),
    };
    let mut graph = TopologyDraft::new("substitution")?;
    let default = gain(5).resolve_with_bounds(bounds)?;
    graph.install("first", &default)?;
    graph.install("second", &default)?;
    let graph = graph.finish_topology()?;
    let mut alternate = gain(5);
    alternate.implementation = "Alternate".into();
    let replacement = alternate.clone().resolve_with_bounds(bounds)?;
    let mut selected = TopologyDraft::new("substitution")?;
    selected.install("first", &default)?;
    selected.install("second", &replacement)?;
    let app = selected.finish()?;
    let resolved = ResolvedDeployment::local(
        &graph,
        app.catalog,
        app.selections,
        TargetTriple::new("x86_64-unknown-linux-gnu")?,
    )?;
    let (image, _) = resolved.lower_portable(&PortableOptions::default())?;
    let actual = image
        .enclaves()
        .values()
        .next()
        .unwrap()
        .reactor_declarations()
        .map(|(_, decl, _)| decl.clone())
        .collect::<Vec<_>>();
    assert_eq!(actual, [gain(5), alternate]);
    Ok(())
}

#[test]
fn local_resolution_equality_ignores_input_ownership() -> anyhow::Result<()> {
    let mut draft = TopologyDraft::new("local")?;
    let component = gain(5).resolve()?;
    draft.install("gain", &component)?;
    let boomerang_builder::authoring::AuthoredApplication {
        topology: graph,
        catalog,
        selections: bindings,
        ..
    } = draft.finish()?;
    let target = TargetTriple::new("x86_64-unknown-linux-gnu")?;
    let borrowed =
        DeploymentResolution::local_borrowed(&graph, &catalog, &bindings, target.clone())?;
    let owned = ResolvedDeployment::local(&graph, catalog.clone(), bindings.clone(), target)?;
    assert_eq!(borrowed, owned);

    let mut canonical = ImplementationBindings::default();
    for binding in bindings {
        canonical.insert(binding).unwrap();
    }
    let explicit = DeploymentResolution::borrowed(
        owned.topology(),
        &catalog,
        &canonical,
        owned.placements().cloned(),
        owned.federates().cloned(),
        CoordinationSelection::Local,
        [],
    )?;
    assert_eq!(explicit, owned);
    Ok(())
}
