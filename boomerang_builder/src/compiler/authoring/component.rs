//! A validated component and its installation into a staged topology.
use super::ports::PortLayout;
use super::*;
use crate::authoring::{BankProjection, DeclaredField, DefinitionOwner};
use crate::descriptor::ComponentDescriptor;
use std::{collections::BTreeSet, sync::Arc};

/// Validated component. Reuse this value for multiple logical instances.
#[derive(Debug)]
pub struct ConfiguredComponent {
    /// Typed definitions retain their issuer across installations.
    pub(crate) definition_owner: Option<DefinitionOwner>,
    /// Named lookup and enumeration order shared by all installations.
    port_layout: Arc<PortLayout>,
    /// Typed declarations and the secondary lookup index for named imports.
    children: Children,
    /// Validated slot and relationship metadata for this component.
    descriptor: ComponentDescriptor,
}

/// Only child fields occupy slots in the parent resource domain.
#[derive(Debug, Default)]
pub(super) struct Children {
    /// Child definitions indexed by the original resource handle.
    entries: tinymap::TinySecondaryMap<DeclaredField, ChildDefinition>,
    /// Local name order for named frontends and diagnostics.
    names: Vec<DeclaredField>,
}

/// Parent-owned metadata for one child declaration.
#[derive(Debug)]
pub(super) struct ChildDefinition {
    /// Local name as declared by the reactor.
    pub(super) name: Arc<str>,
    /// Position within a bank of child reactors.
    pub(super) projection: Option<BankProjection>,
    /// Parent mode that activates this child.
    pub(super) mode: Option<Box<str>>,
}

impl Children {
    /// Retain the original key for typed children and a name index for imports.
    pub(super) fn insert(&mut self, key: DeclaredField, child: ChildDefinition) {
        self.names.push(key);
        self.entries.insert(key, child);
    }
}

impl ConfiguredComponent {
    /// Freeze the validated layouts and attach the declaration to the descriptor.
    pub(super) fn validated(
        declaration: ReactorDeclaration,
        mut descriptor: ComponentDescriptor,
        port_layout: PortLayout,
        mut children: Children,
    ) -> Self {
        children
            .names
            .sort_unstable_by_key(|&key| &children.entries[key].name);
        descriptor.declaration = Some(Arc::new(declaration));
        Self {
            definition_owner: None,
            port_layout: port_layout.finish(),
            children,
            descriptor,
        }
    }

    /// Resolve a child name for an imported declaration.
    pub(super) fn child(&self, name: &str) -> Result<&ChildDefinition, DeclarationError> {
        let children = &self.children;
        children
            .names
            .binary_search_by(|&key| children.entries[key].name.as_ref().cmp(name))
            .map(|index| &children.entries[children.names[index]])
            .map_err(|_| DeclarationError::InvalidChild(name.into()))
    }

    /// Select a child directly by its checked resource key.
    pub(super) fn declared_child(
        &self,
        handle: &crate::authoring::ChildHandle,
    ) -> Option<&ChildDefinition> {
        self.children.entries.get(handle.key_in(self)?)
    }

    /// Check every declared child before any wiring callback observes this tree.
    pub(super) fn check_children(
        &self,
        path: &str,
        installed: Option<InstanceView<'_>>,
    ) -> Result<(), TopologyAuthoringError> {
        // The tree accepts only declared children and rejects duplicate paths.
        // Look up names only to diagnose an incomplete installation.
        if installed.map_or(0, InstanceView::child_count) == self.children.names.len() {
            return Ok(());
        }
        for &key in &self.children.names {
            let name = &self.children.entries[key].name;
            if installed.and_then(|parent| parent.child(name)).is_none() {
                return Err(TopologyAuthoringError::Wiring(format!(
                    "missing child {path}/{name}"
                )));
            }
        }
        Ok(())
    }

    /// Reuse committed descriptors. Keep new descriptors private until the entire tree succeeds.
    pub(super) fn register_addition(
        &self,
        instance: ComponentInstanceId,
        committed: &ImplementationCatalog,
        additions: &mut ImplementationCatalog,
    ) -> Result<ImplementationBinding, DeclarationError> {
        let id = ImplementationId::new(self.declaration().implementation.as_str())?;
        let descriptor = committed.get(&id).unwrap_or_else(|| {
            additions
                .entry(id.clone())
                .or_insert_with(|| self.descriptor.clone())
        });
        if descriptor.bounds() != self.descriptor.bounds()
            || descriptor.reactor_slots() != self.descriptor.reactor_slots()
            || !descriptor
                .declaration
                .as_ref()
                .is_some_and(|decl| decl.compatible(self.declaration()))
        {
            return Err(DeclarationError::Incompatible(id));
        }
        let mut binding = ImplementationBinding::new(instance, id);
        binding.configured = Some((self.shared_declaration(), self.descriptor.bounds()));
        Ok(binding)
    }

    /// Inspect the ordered projection used to construct the descriptor.
    pub fn declaration(&self) -> &ReactorDeclaration {
        self.declaration_arc()
    }

    /// Retain the validated declaration when an independent export outlives this component.
    pub fn shared_declaration(&self) -> Arc<ReactorDeclaration> {
        Arc::clone(self.declaration_arc())
    }

    /// Validation attaches the declaration to the descriptor before publishing this component.
    fn declaration_arc(&self) -> &Arc<ReactorDeclaration> {
        self.descriptor
            .declaration
            .as_ref()
            .expect("validated component")
    }

    /// Export metadata for the implementation catalog.
    pub fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }

    /// Stage the validated declaration in one installation.
    pub(super) fn declare(
        &self,
        topology: &mut ApplicationTopologyBuilder,
        root: ReactorId,
        declaration: DeclarationId,
    ) -> Result<ComponentPorts, TopologyAuthoringError> {
        topology.set_reactor_declaration(
            &ComponentInstanceId::from_path(root.path().clone()),
            self.shared_declaration(),
        );
        let mode_id = |name: &str| root.path().append_name(name).map(ModeId::from_path);
        for slot in self.descriptor.mode_slots() {
            let Some(StablePathSegment::Name(name)) = slot.id.path().segments().last() else {
                unreachable!("reactor modes have named slots")
            };
            topology.add_mode(mode_id(name)?, root.clone(), None, slot.initial)?;
        }
        let ports =
            self.port_layout
                .install(self.definition_owner, topology, &root, declaration)?;
        let mut actions = BTreeSet::from(["__startup", "__shutdown"]);
        for field in &self.declaration().fields {
            match field {
                ReactorField::Deadline(..)
                | ReactorField::Modes(..)
                | ReactorField::ScopedChild(..)
                | ReactorField::Child(_)
                | ReactorField::ChildInput(_, _)
                | ReactorField::ChildOutput(_, _)
                | ReactorField::Input(..)
                | ReactorField::Output(..) => continue,
                ReactorField::Logical(name, nanos, mode, _)
                | ReactorField::Physical(name, nanos, mode, _) => {
                    topology.add_action(
                        ActionId::from_path(root.path().append_name(name.as_str())?),
                        root.clone(),
                        if matches!(field, ReactorField::Physical(..)) {
                            ActionKind::Physical {
                                minimum_delay: Some(time::Duration::nanoseconds(*nanos as i64)),
                            }
                        } else {
                            ActionKind::Logical {
                                minimum_delay: Some(time::Duration::nanoseconds(*nanos as i64)),
                            }
                        },
                        actions.len() as u32,
                        mode.as_deref().map(mode_id).transpose()?,
                    )?;
                    actions.insert(name);
                }
                ReactorField::ScopedTimer(name, nanos, ..)
                | ReactorField::Timer(name, nanos)
                | ReactorField::Periodic(name, nanos, _) => {
                    topology.add_action(
                        ActionId::from_path(root.path().append_name(name.as_str())?),
                        root.clone(),
                        ActionKind::Timer {
                            offset: Some(time::Duration::nanoseconds(*nanos as i64)),
                            period: match field {
                                ReactorField::Periodic(_, _, p)
                                | ReactorField::ScopedTimer(_, _, Some(p), _) => {
                                    Some(time::Duration::nanoseconds(*p as i64))
                                }
                                _ => None,
                            },
                        },
                        actions.len() as u32,
                        match field {
                            ReactorField::ScopedTimer(_, _, _, mode) => Some(mode_id(mode)?),
                            _ => None,
                        },
                    )?;
                    actions.insert(name);
                }
            }
        }
        for (position, method) in self.declaration().reactions.iter().enumerate() {
            let mut targets = BTreeMap::new();
            for trigger in &method.triggers {
                let name = match trigger {
                    ReactionTrigger::Reset => continue,
                    ReactionTrigger::Startup => "__startup",
                    ReactionTrigger::Shutdown => "__shutdown",
                    ReactionTrigger::Field(name) => name,
                };
                targets.insert(name, ReactionRelationFlags::TRIGGER);
            }
            for argument in &method.arguments {
                let flags = match argument {
                    ReactionArgument::Aggregate(..)
                    | ReactionArgument::Transition(..)
                    | ReactionArgument::Tag
                    | ReactionArgument::Stop => continue,
                    ReactionArgument::Presence(_)
                    | ReactionArgument::Read(_)
                    | ReactionArgument::OptionalRead(_) => ReactionRelationFlags::USE,
                    ReactionArgument::Schedule(_) | ReactionArgument::Write(_) => {
                        ReactionRelationFlags::EFFECT
                    }
                };
                targets
                    .entry(argument.name().expect("port argument"))
                    .and_modify(|previous| *previous |= flags)
                    .or_insert(flags);
            }
            let mut positions = [0, 0];
            let mut relations = Vec::new();
            for (name, flags) in targets {
                let path = self.declaration().field_path(root.path(), name)?;
                let action = actions.contains(name);
                let target = if action {
                    ReactionRelationTarget::Action(ActionId::from_path(path))
                } else {
                    ReactionRelationTarget::Port(PortId::from_path(path))
                };
                let index = &mut positions[usize::from(action)];
                relations.push(ReactionRelation::new(target, flags, *index));
                *index += 1;
            }
            let mode = method.mode.as_deref().map(mode_id).transpose()?;
            topology.add_reaction(
                ReactionId::from_path(root.path().append_name(method.name.as_str())?),
                root.clone(),
                relations,
                ReactionOptions {
                    declaration_position: position as u32,
                    enabled_modes: mode.iter().cloned().collect(),
                    reset_modes: mode
                        .iter()
                        .filter(|_| method.triggers.contains(&ReactionTrigger::Reset))
                        .cloned()
                        .collect(),
                    mode,
                    transition: method
                        .transitions()
                        .next()
                        .map(|(name, kind)| mode_id(name).map(|id| ModeTransition::new(id, kind)))
                        .transpose()?,
                },
            )?;
        }
        Ok(ports)
    }
}
