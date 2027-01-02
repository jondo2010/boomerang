//! Explicit replacement selection preserves the existing compiler entry point.
mod common;

use boomerang_codegen::PortableOptions;

use common::explicit::{body, Action, Body, Definition};

fn access_schedule() -> Definition {
    Definition {
        contract: "test.access_schedule",
        root: "Node",
        bounds: [4, 64, 64, 64],
        ports: &["input", "output"],
        modes: &[],
        actions: vec![],
        bodies: vec![
            Body {
                reads: &["input"],
                ..body("z_first", "startup")
            },
            Body {
                writes: &["output"],
                ..body("a_second", "startup")
            },
        ],
    }
}

enum AccessTopology {
    Independent,
    Chain,
    Feedback,
    Fanout,
}

fn access_topology(shape: &AccessTopology) -> boomerang_builder::compiler::ApplicationTopology {
    use boomerang_builder::compiler::*;
    let mut topology = ApplicationTopologyBuilder::new("access").unwrap();
    let enclave = "first";
    let first = access_schedule()
        .install(&mut topology, "first", Some(enclave))
        .unwrap()
        .1;
    let second = access_schedule()
        .install(&mut topology, "second", Some(enclave))
        .unwrap()
        .1;
    if !matches!(shape, AccessTopology::Independent) {
        common::explicit::connect(
            &mut topology,
            &first,
            &second,
            ConnectionSemantics::Logical { after: None },
        )
        .unwrap();
    }
    if matches!(shape, AccessTopology::Feedback) {
        common::explicit::connect(
            &mut topology,
            &second,
            &first,
            ConnectionSemantics::Logical { after: None },
        )
        .unwrap();
    }
    if matches!(shape, AccessTopology::Fanout) {
        let third = access_schedule()
            .install(&mut topology, "third", Some(enclave))
            .unwrap()
            .1;
        common::explicit::connect(
            &mut topology,
            &first,
            &third,
            ConnectionSemantics::Logical { after: None },
        )
        .unwrap();
    }
    topology.finish().unwrap()
}

fn access_compilation(shape: AccessTopology) -> boomerang_codegen::Compilation {
    use boomerang_builder::compiler::*;
    use boomerang_codegen::*;
    let mut compilation = Compilation::new(
        access_topology(&shape),
        common::configuration(),
        FederateId::new("local").unwrap(),
        common::target(),
    );
    compilation
        .register(
            ImplementationId::new("access").unwrap(),
            access_schedule().descriptor(),
            PayloadExports::new("crate::access_schedule::__boomerang::payload").unwrap(),
        )
        .unwrap();
    for component in ["first", "second"] {
        common::select(&mut compilation, component, "access");
    }
    if matches!(shape, AccessTopology::Fanout) {
        common::select(&mut compilation, "third", "access");
    }
    compilation
}

fn access_levels(
    image: &boomerang_builder::compiler::OwnedCompiledDeployment,
) -> std::collections::BTreeMap<String, u32> {
    use boomerang_builder::compiler::RequiredBinding;
    let enclave = image.enclaves().values().next().unwrap();
    enclave
        .reactions()
        .values()
        .map(|row| {
            let RequiredBinding::Reaction {
                component,
                reaction,
                ..
            } = enclave.required_bindings().get(row.binding()).unwrap()
            else {
                unreachable!()
            };
            (format!("{component}/{reaction}"), row.dependency_level())
        })
        .collect()
}

#[test]
fn portable_levels_serialize_state_in_authored_order_and_retain_independent_reactors() {
    let output = access_compilation(AccessTopology::Independent)
        .compile_portable(PortableOptions::default())
        .unwrap();
    assert_eq!(
        access_levels(&output.image),
        std::collections::BTreeMap::from([
            ("first/Node/z_first".into(), 0),
            ("first/Node/a_second".into(), 1),
            ("second/Node/z_first".into(), 0),
            ("second/Node/a_second".into(), 1),
        ])
    );
}

#[test]
fn portable_levels_wait_for_nontriggering_input_producers() {
    let output = access_compilation(AccessTopology::Chain)
        .compile_portable(PortableOptions::default())
        .unwrap();
    assert_eq!(
        access_levels(&output.image),
        std::collections::BTreeMap::from([
            ("first/Node/z_first".into(), 0),
            ("first/Node/a_second".into(), 1),
            ("second/Node/z_first".into(), 2),
            ("second/Node/a_second".into(), 3),
        ])
    );
}

#[test]
fn portable_priority_precedes_authored_order_within_one_reactor() {
    use boomerang_builder::{compiler::local::PortableReactionPolicy, compiler::*, ReactionSlotId};
    let mut options = PortableOptions::default();
    options.reactions.insert(
        (
            ComponentInstanceId::new("first").unwrap(),
            ReactionSlotId::new("Node/z_first").unwrap(),
        ),
        PortableReactionPolicy {
            priority: 9,
            deadline: None,
        },
    );
    let output = access_compilation(AccessTopology::Independent)
        .compile_portable(options)
        .unwrap();
    assert_eq!(access_levels(&output.image)["first/Node/a_second"], 0);
    assert_eq!(access_levels(&output.image)["first/Node/z_first"], 1);
    assert_eq!(
        output.companions[0]
            .reactions
            .iter()
            .map(|policy| policy.priority)
            .max(),
        Some(9)
    );
}

#[test]
fn ordinary_lowering_retains_its_existing_levels() {
    use boomerang_builder::compiler::*;
    let id = ImplementationId::new("access").unwrap();
    let mut catalog = ImplementationCatalog::new();
    catalog.insert(id.clone(), access_schedule().descriptor());
    let inputs = boomerang_codegen::DeploymentInputs {
        topology: access_topology(&AccessTopology::Chain),
        configuration: common::configuration(),
        catalog,
        bindings: ["first", "second"]
            .map(|name| {
                ImplementationBinding::new(ComponentInstanceId::new(name).unwrap(), id.clone())
            })
            .into(),
    };
    assert!(access_levels(&inputs.lower().unwrap())
        .values()
        .all(|level| *level == 0));
}

#[test]
fn portable_shared_immutable_inputs_retain_parallel_levels() {
    let output = access_compilation(AccessTopology::Fanout)
        .compile_portable(PortableOptions::default())
        .unwrap();
    let levels = access_levels(&output.image);
    assert_eq!(levels["second/Node/z_first"], 2);
    assert_eq!(levels["third/Node/z_first"], 2);
}

#[test]
fn portable_cycle_diagnostics_identify_dataflow_and_state_precedence() {
    use boomerang_builder::compiler::{CompileError, PrecedenceCause};
    let error = access_compilation(AccessTopology::Feedback)
        .compile_portable(PortableOptions::default())
        .err()
        .unwrap();
    let source = std::error::Error::source(&error).unwrap();
    let CompileError::ReactionCycle {
        enclave,
        reactions,
        dependencies,
    } = source.downcast_ref::<CompileError>().unwrap()
    else {
        panic!("expected a reaction cycle: {source}")
    };
    assert_eq!(enclave.to_string(), "first");
    assert_eq!(
        reactions
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        [
            "first/a_second",
            "first/z_first",
            "second/a_second",
            "second/z_first"
        ]
    );
    let edges = dependencies
        .iter()
        .map(|edge| {
            (
                edge.before.to_string(),
                edge.after.to_string(),
                match &edge.cause {
                    PrecedenceCause::Port(port) => format!("port:{port}"),
                    PrecedenceCause::ReactorState(reactor) => format!("state:{reactor}"),
                },
            )
        })
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        edges,
        std::collections::BTreeSet::from([
            (
                "first/a_second".into(),
                "second/z_first".into(),
                "port:first/output".into()
            ),
            (
                "second/a_second".into(),
                "first/z_first".into(),
                "port:first/input".into()
            ),
            (
                "first/z_first".into(),
                "first/a_second".into(),
                "state:first".into()
            ),
            (
                "second/z_first".into(),
                "second/a_second".into(),
                "state:second".into()
            ),
        ])
    );
}

#[test]
fn portable_handler_only_effects_precede_downstream_reads() {
    use boomerang_builder::{compiler::local::*, compiler::*, ReactionSlotId};
    let mut options = PortableOptions::default();
    options.reactions.insert(
        (
            ComponentInstanceId::new("first").unwrap(),
            ReactionSlotId::new("Node/z_first").unwrap(),
        ),
        PortableReactionPolicy {
            priority: 9,
            deadline: Some(PortableDeadline {
                relative_nanos: 5,
                on_miss: Some(PortableDeadlineMiss::Handler(
                    ReactionSlotId::new("Node/a_second").unwrap(),
                )),
            }),
        },
    );
    let output = access_compilation(AccessTopology::Chain)
        .compile_portable(options)
        .unwrap();
    assert_eq!(
        access_levels(&output.image),
        std::collections::BTreeMap::from([
            ("first/Node/a_second".into(), 0),
            ("first/Node/z_first".into(), 1),
            ("second/Node/z_first".into(), 2),
            ("second/Node/a_second".into(), 3),
        ])
    );
}

#[test]
fn portable_handler_only_reads_wait_for_upstream_writes() {
    use boomerang_builder::{compiler::local::*, compiler::*, ReactionSlotId};
    let mut options = PortableOptions::default();
    for component in ["first", "second"] {
        options.reactions.insert(
            (
                ComponentInstanceId::new(component).unwrap(),
                ReactionSlotId::new("Node/z_first").unwrap(),
            ),
            PortableReactionPolicy {
                priority: 9,
                deadline: None,
            },
        );
    }
    options.reactions.insert(
        (
            ComponentInstanceId::new("second").unwrap(),
            ReactionSlotId::new("Node/a_second").unwrap(),
        ),
        PortableReactionPolicy {
            priority: 0,
            deadline: Some(PortableDeadline {
                relative_nanos: 5,
                on_miss: Some(PortableDeadlineMiss::Handler(
                    ReactionSlotId::new("Node/z_first").unwrap(),
                )),
            }),
        },
    );
    let output = access_compilation(AccessTopology::Chain)
        .compile_portable(options)
        .unwrap();
    assert_eq!(
        access_levels(&output.image),
        std::collections::BTreeMap::from([
            ("first/Node/a_second".into(), 0),
            ("first/Node/z_first".into(), 1),
            ("second/Node/a_second".into(), 1),
            ("second/Node/z_first".into(), 2),
        ])
    );
}

/// Detect initialization while the compiler validates a rejected configuration.
static INITIALIZED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
#[derive(boomerang::Reactor)]
struct Counted;

#[boomerang::reactions]
impl Counted {
    #[init]
    fn new(_: ()) -> Self {
        INITIALIZED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self
    }

    #[reaction(startup)]
    fn start(&mut self) {}
}

fn projector() -> Definition {
    use boomerang_builder::compiler::{ActionKind, ModeTransitionKind, SignedDuration};
    let interval = Some(SignedDuration::nanoseconds(5));
    Definition {
        contract: "test.projector",
        root: "Projector",
        bounds: [8, 128, 64, 64],
        ports: &["input", "output"],
        modes: &["idle", "active"],
        actions: vec![
            Action(
                "later",
                ActionKind::Logical {
                    minimum_delay: None,
                },
                None,
            ),
            Action(
                "timer",
                ActionKind::Timer {
                    offset: interval,
                    period: interval,
                },
                Some("active"),
            ),
        ],
        bodies: vec![
            Body {
                writes: &["output", "later"],
                ..body("emit", "startup")
            },
            body("connected", "input"),
            Body {
                writes: &["output"],
                ..body("action", "later")
            },
            Body {
                transition: Some(("active", ModeTransitionKind::Reset)),
                ..body("transition", "startup")
            },
            Body {
                name: "handler",
                writes: &["output"],
                ..Body::default()
            },
            Body {
                scope: Some("active"),
                writes: &["output"],
                ..body("timed", "timer")
            },
            Body {
                scope: Some("active"),
                writes: &["output"],
                ..body("entered", "startup")
            },
            Body {
                scope: Some("active"),
                writes: &["later"],
                ..body("restored", "reset")
            },
        ],
    }
}

/// Three instances share an Enclave; only first has an outgoing connection to second.
fn projected() -> boomerang_codegen::Compilation {
    use boomerang_builder::compiler::*;
    use boomerang_codegen::*;
    let mut topology = ApplicationTopologyBuilder::new("projection").unwrap();
    let enclave = "first";
    let a = projector()
        .install(&mut topology, "first", Some(enclave))
        .unwrap()
        .1;
    let b = projector()
        .install(&mut topology, "second", Some(enclave))
        .unwrap()
        .1;
    projector()
        .install(&mut topology, "third", Some(enclave))
        .unwrap();
    common::explicit::connect(
        &mut topology,
        &a,
        &b,
        ConnectionSemantics::Logical { after: None },
    )
    .unwrap();
    let mut c = Compilation::new(
        topology.finish().unwrap(),
        common::configuration(),
        FederateId::new("local").unwrap(),
        common::target(),
    );
    c.register(
        ImplementationId::new("projector").unwrap(),
        projector().descriptor(),
        PayloadExports::new("crate::projector::__boomerang::payload").unwrap(),
    )
    .unwrap();
    for component in ["first", "second", "third"] {
        c.select(
            ComponentInstanceId::new(component).unwrap(),
            ImplementationId::new("projector").unwrap(),
        )
        .unwrap();
    }
    c
}

#[test]
fn portable_projections_include_actions_modal_work_and_handler_consequences() {
    use boomerang_builder::compiler::local::*;
    use boomerang_builder::{compiler::*, ReactionSlotId};
    let mut options = PortableOptions::default();
    options.reactions.insert(
        (
            ComponentInstanceId::new("first").unwrap(),
            ReactionSlotId::new("Projector/connected").unwrap(),
        ),
        PortableReactionPolicy {
            priority: 3,
            deadline: Some(PortableDeadline {
                relative_nanos: 5,
                on_miss: Some(PortableDeadlineMiss::Handler(
                    ReactionSlotId::new("Projector/handler").unwrap(),
                )),
            }),
        },
    );
    let output = projected().compile_portable(options).unwrap();
    let enclave = output.image.enclaves().values().next().unwrap();
    let local = &output.companions[0];
    for (key, row) in enclave.reactions().iter() {
        let RequiredBinding::Reaction {
            component,
            reaction,
            ..
        } = enclave.required_bindings().get(row.binding()).unwrap()
        else {
            unreachable!()
        };
        let range = local.reaction_dependants[key.as_u32() as usize];
        let actual = local.dependants
            [range.start() as usize..(range.start() + range.len()) as usize]
            .iter()
            .map(|r| r.as_u32())
            .collect::<Vec<_>>();
        let downstream = component.to_string() == "first"
            && [
                "Projector/emit",
                "Projector/action",
                "Projector/transition",
                "Projector/handler",
                "Projector/entered",
                "Projector/restored",
                "Projector/timed",
                "Projector/connected",
            ]
            .contains(&reaction.path().to_string().as_str());
        let owner = row.reactor().as_u32();
        let expected = if downstream { vec![0, 1] } else { vec![owner] };
        assert_eq!(actual, expected, "{component}/{reaction:?}");
    }
}

#[test]
fn portable_deadline_configuration_rejects_unresolved_prohibited_and_unknown_policies() {
    use boomerang_builder::compiler::local::*;
    use boomerang_builder::{compiler::*, ReactionSlotId};
    for (slot, policy, expected) in [
        ("Projector/emit", None, "unresolved"),
        (
            "Projector/emit",
            Some(PortableDeadlineMiss::ExecuteLate),
            "prohibited",
        ),
        (
            "Projector/missing",
            Some(PortableDeadlineMiss::Skip),
            "unknown",
        ),
    ] {
        let mut options = PortableOptions::default();
        options.reactions.insert(
            (
                ComponentInstanceId::new("first").unwrap(),
                ReactionSlotId::new(slot).unwrap(),
            ),
            PortableReactionPolicy {
                priority: 0,
                deadline: Some(PortableDeadline {
                    relative_nanos: 0,
                    on_miss: policy,
                }),
            },
        );
        assert!(projected()
            .compile_portable(options)
            .err()
            .unwrap()
            .to_string()
            .contains(expected));
    }
}

#[test]
fn portable_selection_emits_only_replacement_definitions() {
    let output = common::ready()
        .compile_portable(PortableOptions::default())
        .unwrap();
    assert!(output.source.contains("boomerang_runtime"));
    assert!(output.source.contains("PORTABLE_CALLBACK_ABI"));
    assert!(output.source.contains("assert_descriptor_fingerprint"));
    assert_eq!(output.image.enclaves().len(), 1);
    assert_eq!(output.companions.len(), 1);
    let enclave = output.image.enclaves().values().next().unwrap();
    assert_eq!(enclave.reactors().len(), 2);
    assert_eq!(enclave.reactions().len(), 2);
    assert_eq!(output.companions[0].capacities.events, 32);
    assert_eq!(enclave.storage_bounds().state_bytes(), 1024);
    assert_eq!(enclave.storage_bounds().payload_bytes(), 2048);
    assert_eq!(enclave.storage_bounds().scratch_bytes(), 512);

    let local = &output.companions[0];
    assert_eq!(local.reaction_dependants.len(), 2);
    for (index, range) in local.reaction_dependants.iter().enumerate() {
        assert_eq!(
            local.dependants[range.start() as usize..(range.start() + range.len()) as usize],
            [boomerang_runtime_types::image::ReactorIndex::new(
                index as u32
            )]
        );
    }
    assert_eq!(local.capacities.events, 32);
}

#[test]
fn portable_selection_rejects_invalid_capacities() {
    let options = PortableOptions {
        work_per_turn: 0,
        ..PortableOptions::default()
    };
    let error = common::ready().compile_portable(options).err().unwrap();
    assert!(error.to_string().contains("work_per_turn"));
}

#[test]
fn portable_rejection_never_evaluates_authored_initializers() {
    use boomerang_builder::compiler::*;
    use boomerang_builder::{DescriptorBound::Known, DescriptorBounds};
    use boomerang_codegen::{CodegenInput, Compilation};
    let bounds = DescriptorBounds {
        queue_capacity: Known(4),
        payload_bytes: Known(64),
        state_bytes: Known(64),
        scratch_bytes: Known(64),
    };
    let mut topology = boomerang::ApplicationBuilder::with_bounds("counted", bounds).unwrap();
    topology.component::<Counted>("first", ()).unwrap();
    let graph = topology.finish().unwrap();
    let mut plan = PlacementBuilder::new(graph.topology());
    let local = plan.federate("local").unwrap();
    let first = plan.named_enclave(&local, "first").unwrap();
    plan.default_destination(&first).unwrap();
    let plan = plan.finish().unwrap();
    let c = Compilation::local_application(
        CodegenInput::from_authored(graph).unwrap(),
        plan,
        common::target(),
    )
    .unwrap();
    let Err(error) = c.compile_portable(PortableOptions {
        admissions: 0,
        ..PortableOptions::default()
    }) else {
        panic!("zero admissions must fail");
    };
    assert!(error.to_string().contains("admissions"), "{error}");
    assert_eq!(INITIALIZED.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[test]
fn portable_fingerprints_share_neutral_type_identity() {
    use boomerang_runtime_types::binding::{assert_descriptor_fingerprint, DescriptorFingerprint};
    let value: DescriptorFingerprint = access_schedule().descriptor().fingerprint();
    let mut bytes = value.to_bytes();
    assert_descriptor_fingerprint(value, DescriptorFingerprint::new(bytes));
    bytes[0] ^= 1;
    assert!(std::panic::catch_unwind(|| assert_descriptor_fingerprint(
        value,
        DescriptorFingerprint::new(bytes)
    ))
    .is_err());
}

#[test]
fn portable_selection_scopes_enclaves_to_the_selected_federate() {
    use boomerang_builder::compiler::*;
    use boomerang_codegen::Compilation;
    let mut topology = ApplicationTopologyBuilder::new("app").unwrap();
    let a = "first";
    let b = "second";
    common::controller::definition()
        .install(&mut topology, "first", Some(a))
        .unwrap();
    common::controller::definition()
        .install(&mut topology, "second", Some(b))
        .unwrap();
    let mut config = common::configuration();
    config.placements.push(PlacementAssignment::new(
        PlacementGroupId::new("placement/second").unwrap(),
        FederateId::new("local").unwrap(),
    ));
    let mut c = Compilation::new(
        topology.finish().unwrap(),
        config,
        FederateId::new("local").unwrap(),
        common::target(),
    );
    common::register(
        &mut c,
        "controller",
        "crate::controller::__boomerang::payload",
    );
    common::select(&mut c, "first", "controller");
    common::select(&mut c, "second", "controller");
    let mut options = PortableOptions::default();
    options.reactions.insert(
        (
            ComponentInstanceId::new("second").unwrap(),
            boomerang_builder::ReactionSlotId::new("Controller/tick").unwrap(),
        ),
        boomerang_builder::compiler::local::PortableReactionPolicy {
            priority: 9,
            deadline: None,
        },
    );
    // The second Enclave owns a different policy at a nonzero global offset.
    let mut network = common::configuration();
    let remote = FederateId::new("remote").unwrap();
    network.coordination = CoordinationSelection::Distributed {
        backend: CoordinationBackend::CentralRti,
    };
    network.placements.push(PlacementAssignment::new(
        PlacementGroupId::new("placement/second").unwrap(),
        remote.clone(),
    ));
    network.federates.push(FederateConfig::new(
        remote.clone(),
        common::target().triple().clone(),
        RuntimeBackendId::new("next").unwrap(),
        boomerang_runtime_types::image::RecoveryPolicy::FailStop,
    ));
    let deployment = c.application().compile_portable(network, &options).unwrap();
    let member = deployment
        .generate_federate(remote.as_str(), &common::target())
        .unwrap();
    // Disconnected members remain portable, but cannot exchange a value under the hosted runner.
    assert!(deployment
        .generate_hosted_federate(remote.as_str(), &common::target())
        .is_err());
    assert!(member.contains("pub mod second"));
    assert!(!member.contains("pub mod first"));
    assert!(member.contains("priority: 9"));
    let wrong = boomerang_codegen::TargetContext::new("aarch64-unknown-linux-gnu").unwrap();
    assert_eq!(
        deployment
            .generate_federate(remote.as_str(), &wrong)
            .unwrap_err()
            .diagnostic
            .code,
        boomerang_codegen::DiagnosticCode::TargetMismatch
    );

    let output = c.compile_portable(options).unwrap();
    assert_eq!(output.companions.len(), 2);
    assert_eq!(output.companions[0].reactions[0].priority, 0);
    assert_eq!(output.companions[1].reactions[0].priority, 9);
    assert!(output.source.contains("pub mod first"));
    assert!(output.source.contains("pub mod second"));
    assert!(output.source.contains("pub struct DeploymentParts"));
    assert!(!output.source.contains("LeasePoolFactory"));
    assert!(!output.source.contains("LeasePools"));
    assert!(!output.source.contains("boomerang_hosted"));
    assert!(!output.source.contains("boomerang_embassy"));
}

#[test]
fn portable_callback_arguments_preserve_cross_domain_declaration_order() {
    use boomerang_builder::compiler::CallbackArgument;
    let output = projected()
        .compile_portable(PortableOptions::default())
        .unwrap();
    let enclave = output.image.enclaves().values().next().unwrap();
    let plan = enclave.callback_arguments();
    assert_eq!(plan.len(), enclave.reactions().len());
    let emit = enclave
        .reactions()
        .iter()
        .find(|(_, reaction)| {
            enclave
                .required_bindings()
                .get(reaction.binding())
                .unwrap()
                .symbol()
                == "reaction_Projector_2femit"
        })
        .unwrap()
        .0;
    assert!(matches!(
        plan[emit.as_u32() as usize].as_slice(),
        [
            CallbackArgument::Presence(_),
            CallbackArgument::Output(_),
            CallbackArgument::Action(_)
        ]
    ));
    let connected = enclave
        .reactions()
        .iter()
        .filter(|(_, reaction)| {
            enclave
                .required_bindings()
                .get(reaction.binding())
                .unwrap()
                .symbol()
                == "reaction_Projector_2fconnected"
        })
        .map(|(key, _)| key)
        .collect::<Vec<_>>();
    assert_eq!(connected.len(), 3);
    for key in connected {
        assert!(matches!(
            plan[key.as_u32() as usize].as_slice(),
            [CallbackArgument::Input(_)]
        ));
    }
}

#[test]
fn resource_manifest_requires_a_type_alias_path() {
    for path in [
        "",
        "crate::Application<u8>",
        "crate::Application()",
        "crate::Application; fn injected() {}",
    ] {
        assert!(
            common::ready().with_resource_manifest(path).is_err(),
            "accepted {path:?}"
        );
    }
}

#[test]
fn portable_composition_escapes_reserved_and_numeric_enclave_names() {
    use boomerang_builder::compiler::*;
    use boomerang_codegen::Compilation;
    let mut topology = ApplicationTopologyBuilder::new("escaped").unwrap();
    let mut configuration = common::configuration();
    configuration.placements.clear();
    for (enclave, component) in [("self", "self"), ("0", "0")] {
        let placement = enclave;
        common::controller::definition()
            .install(&mut topology, component, Some(placement))
            .unwrap();
        configuration.placements.push(PlacementAssignment::new(
            PlacementGroupId::new(format!("placement/{enclave}")).unwrap(),
            FederateId::new("local").unwrap(),
        ));
    }
    let mut compilation = Compilation::new(
        topology.finish().unwrap(),
        configuration,
        FederateId::new("local").unwrap(),
        common::target(),
    );
    common::register(
        &mut compilation,
        "controller",
        "crate::controller::__boomerang::payload",
    );
    for component in ["self", "0"] {
        common::select(&mut compilation, component, "controller");
    }
    let output = compilation
        .compile_portable(PortableOptions::default())
        .unwrap();
    assert!(output.source.contains("pub mod enclave__self"));
    assert!(output.source.contains("pub mod enclave__0"));
}
