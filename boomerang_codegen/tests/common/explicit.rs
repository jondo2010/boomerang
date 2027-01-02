//! Small single-reactor contracts for the explicit descriptor and callback ABI tests.
//! The same records supply the instance topology and the implementation descriptor.
use boomerang_builder::{compiler::*, *};
use DescriptorRelationshipKind as Role;
use DescriptorRelationshipTarget as Target;

/// One input and one output suffice for the routing tests.
pub struct Ports {
    /// Incoming connection, if present.
    pub input: Option<PortId>,
    /// Outgoing connection, if present.
    pub output: Option<PortId>,
}

/// One action with its optional mode scope.
pub struct Action(
    /// Local action name.
    pub &'static str,
    /// Clock and timing parameters.
    pub ActionKind,
    /// Owning mode, if any.
    pub Option<&'static str>,
);

/// Reaction metadata in callback argument order.
#[derive(Default)]
pub struct Body {
    /// Local reaction name.
    pub name: &'static str,
    /// Activation source. A deadline handler has no trigger.
    pub trigger: Option<&'static str>,
    /// Additional inputs that do not trigger this reaction.
    pub reads: &'static [&'static str],
    /// Published ports and scheduled actions in callback order.
    pub writes: &'static [&'static str],
    /// Mode that enables this reaction.
    pub scope: Option<&'static str>,
    /// Transition target and entry policy.
    pub transition: Option<(&'static str, ModeTransitionKind)>,
    /// The callback reports a direct effect.
    pub external: bool,
}

/// A reaction with one activation source.
pub fn body(name: &'static str, trigger: &'static str) -> Body {
    Body {
        name,
        trigger: Some(trigger),
        ..Body::default()
    }
}

/// Explicit target contract. The first mode is initial.
pub struct Definition {
    /// Contract identity for registration.
    pub contract: &'static str,
    /// Root used in target symbol names.
    pub root: &'static str,
    /// Queue capacity followed by payload, state, and scratch byte limits.
    pub bounds: [u64; 4],
    /// Port names in declaration order.
    pub ports: &'static [&'static str],
    /// Actions and timers after startup and shutdown.
    pub actions: Vec<Action>,
    /// Mode names in declaration order.
    pub modes: &'static [&'static str],
    /// Reactions in declaration order.
    pub bodies: Vec<Body>,
}

impl Definition {
    /// Build stable slots without loading the target module.
    pub fn descriptor(&self) -> ComponentDescriptor {
        let root = ReactorSlotId::new(self.root).unwrap();
        let path = |name: &str| root.path().append_name(name).unwrap();
        let ports = self
            .ports
            .iter()
            .map(|name| PortSlot {
                id: PortSlotId::from_path(path(name)),
                reactor: root.clone(),
                direction: if *name == "input" {
                    PortDirection::Input
                } else {
                    PortDirection::Output
                },
            })
            .collect();
        let actions = self
            .actions
            .iter()
            .map(|Action(name, ..)| ActionSlot {
                id: ActionSlotId::from_path(path(name)),
                reactor: root.clone(),
            })
            .collect();
        let modes = self
            .modes
            .iter()
            .enumerate()
            .map(|(i, name)| ModeSlot {
                id: ModeSlotId::from_path(path(name)),
                reactor: root.clone(),
                initial: i == 0,
                parent: None,
            })
            .collect();
        let mut relationships = Vec::new();
        let mut reactions = Vec::new();
        for (i, body) in self.bodies.iter().enumerate() {
            let id = ReactionSlotId::from_path(path(body.name));
            reactions.push(ReactionSlot {
                id: id.clone(),
                reactor: root.clone(),
                declaration_position: i as u32,
                external_effect: body
                    .external
                    .then_some(boomerang_runtime_types::image::EffectContract::Supervised),
            });
            for (kind, names) in [
                (Role::Trigger, body.trigger.as_slice()),
                (Role::Use, body.reads),
                (Role::Effect, body.writes),
                (Role::Scope, body.scope.as_slice()),
            ] {
                for (position, &name) in names.iter().enumerate() {
                    let target = match name {
                        "startup" => Target::Lifecycle(DescriptorLifecycle::Startup),
                        "shutdown" => Target::Lifecycle(DescriptorLifecycle::Shutdown),
                        "reset" => Target::Lifecycle(DescriptorLifecycle::Reset),
                        "input" | "output" => Target::Port(PortSlotId::from_path(path(name))),
                        _ if kind == Role::Scope => Target::Mode(ModeSlotId::from_path(path(name))),
                        _ => Target::Action(ActionSlotId::from_path(path(name))),
                    };
                    relationships.push(DescriptorRelationship {
                        reaction: id.clone(),
                        kind,
                        target,
                        mode_transition: None,
                        declaration_position: position as u32,
                    });
                }
            }
            if let Some((mode, kind)) = body.transition {
                relationships.push(DescriptorRelationship {
                    reaction: id,
                    kind: Role::Mode,
                    target: Target::Mode(ModeSlotId::from_path(path(mode))),
                    mode_transition: Some(kind),
                    declaration_position: 0,
                });
            }
        }
        let [queue_capacity, payload_bytes, state_bytes, scratch_bytes] =
            self.bounds.map(DescriptorBound::Known);
        ComponentDescriptor::try_new(
            ContractId::new(self.contract).unwrap(),
            1,
            COMPONENT_DESCRIPTOR_MACRO_ABI,
            vec![ReactorSlot {
                id: root,
                parent: None,
                capabilities: None,
            }],
            ports,
            actions,
            reactions,
            modes,
            vec![],
            vec![],
            relationships,
            vec![],
            vec![],
            DescriptorBounds {
                queue_capacity,
                payload_bytes,
                state_bytes,
                scratch_bytes,
            },
        )
        .unwrap()
    }
}

impl Definition {
    /// Import the explicit ABI records without creating an authored reactor declaration.
    pub fn install(
        &self,
        t: &mut ApplicationTopologyBuilder,
        name: &str,
        enclave: Option<&str>,
    ) -> Result<(Instance<()>, Ports), TopologyAuthoringError> {
        let instance = t.add_component(ComponentInstance::new(name, self.contract, 1)?)?;
        let root = ReactorId::new(name)?;
        if let Some(local) = enclave {
            let id = StableEnclaveId::new(local)?;
            let group = PlacementGroupId::new(format!("placement/{local}"))?;
            if local == name {
                t.add_enclave(id.clone(), root.clone())?;
                t.add_placement_group(group.clone(), None)?;
            }
            t.add_reactor(Reactor::placed(
                root.clone(),
                instance.id().clone(),
                None,
                None,
                id,
                Some(group),
                None,
            ))?;
        } else {
            t.add_logical_reactor(Reactor::new(
                root.clone(),
                instance.id().clone(),
                None,
                None,
                None,
            ))?;
        }
        for (index, (event, kind)) in [
            ("__startup", ActionKind::Startup),
            ("__shutdown", ActionKind::Shutdown),
        ]
        .into_iter()
        .enumerate()
        {
            t.add_action(
                ActionId::from_path(root.path().append_name(event)?),
                root.clone(),
                kind,
                index as u32,
                None,
            )?;
        }
        let path = |name: &str| root.path().append_name(name).unwrap();
        let mode = |name: &str| ModeId::from_path(path(name));
        let mut ports = Ports {
            input: None,
            output: None,
        };
        for (i, &name) in self.ports.iter().enumerate() {
            let (slot, direction) = match name {
                "input" => (&mut ports.input, PortDirection::Input),
                "output" => (&mut ports.output, PortDirection::Output),
                _ => unreachable!(),
            };
            let id = PortId::from_path(path(name));
            t.add_port(id.clone(), root.clone(), direction, None, i as u32, None)?;
            *slot = Some(id);
        }
        for (i, name) in self.modes.iter().enumerate() {
            t.add_mode(mode(name), root.clone(), None, i == 0)?;
        }
        for (i, Action(name, kind, scope)) in self.actions.iter().enumerate() {
            t.add_action(
                ActionId::from_path(path(name)),
                root.clone(),
                *kind,
                i as u32 + 2,
                scope.map(mode),
            )?;
        }
        for (i, body) in self.bodies.iter().enumerate() {
            use ReactionRelationFlags as F;
            let mut targets = Vec::<(&str, F)>::new();
            for (names, flags) in [
                (body.trigger.as_slice(), F::TRIGGER | F::USE),
                (body.reads, F::USE),
                (body.writes, F::EFFECT),
            ] {
                for &name in names {
                    if name == "reset" {
                        continue;
                    }
                    if let Some((_, old)) = targets.iter_mut().find(|(n, _)| *n == name) {
                        *old |= flags;
                    } else {
                        targets.push((name, flags));
                    }
                }
            }
            let mut positions = [0, 0];
            let relations = targets.into_iter().map(|(name, flags)| {
                let port = self.ports.contains(&name);
                let target = if port {
                    ReactionRelationTarget::Port(PortId::from_path(path(name)))
                } else {
                    let name = match name {
                        "startup" => "__startup",
                        "shutdown" => "__shutdown",
                        other => other,
                    };
                    ReactionRelationTarget::Action(ActionId::from_path(path(name)))
                };
                let position = &mut positions[usize::from(port)];
                let relation = ReactionRelation::new(target, flags, *position);
                *position += 1;
                relation
            });
            let scope = body.scope.map(mode);
            t.add_reaction(
                ReactionId::from_path(path(body.name)),
                root.clone(),
                relations,
                ReactionOptions {
                    declaration_position: i as u32,
                    enabled_modes: scope.iter().cloned().collect(),
                    reset_modes: scope
                        .iter()
                        .filter(|_| body.trigger == Some("reset"))
                        .cloned()
                        .collect(),
                    mode: scope,
                    transition: body
                        .transition
                        .map(|(name, kind)| ModeTransition::new(mode(name), kind)),
                },
            )?;
        }
        Ok((instance, ports))
    }
}

/// Connect explicit ABI ports with the requested route semantics.
#[allow(dead_code)]
pub fn connect(
    t: &mut ApplicationTopologyBuilder,
    source: &Ports,
    sink: &Ports,
    semantics: ConnectionSemantics,
) -> Result<(), TopologyAuthoringError> {
    let output = source.output.as_ref().unwrap();
    let input = sink.input.as_ref().unwrap();
    let id = StablePath::from_name("boundary")?
        .append_name(output.to_string())?
        .append_name(input.to_string())?
        .append_name("c0")?;
    t.add_connection(
        BoundaryId::from_path(id),
        output.clone(),
        input.clone(),
        semantics,
    )?;
    Ok(())
}
