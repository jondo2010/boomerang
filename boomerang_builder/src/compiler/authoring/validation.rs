//! Validate normalized resources and reactions against the descriptor contract.
use super::*;
use super::{
    component::{ChildDefinition, Children},
    import::port_path,
    ports::PortLayout,
};
use crate::authoring::{BankProjection, DeclaredField};
use crate::descriptor::{
    ActionSlot, ActionSlotId, ComponentDescriptor, DescriptorBounds, DescriptorLifecycle,
    DescriptorRelationship, DescriptorRelationshipKind as Kind,
    DescriptorRelationshipTarget as Target, ModeSlot, ModeSlotId, PortSlot, PortSlotId,
    ReactionSlot, ReactionSlotId, ReactorSlot, ReactorSlotId, COMPONENT_DESCRIPTOR_MACRO_ABI,
};
use boomerang_runtime_types::image::DeadlineMiss;
use std::{any::TypeId, collections::BTreeSet};

/// Member names in numeric order at the named descriptor boundary.
type BankIndex<'a> = BTreeMap<&'a str, tinymap::TinyMap<BankPosition, Option<&'a str>>>;

impl ReactorDeclaration {
    /// Validate typed declarations and normalized imports through the same descriptor path.
    pub(crate) fn resolve_projected(
        self,
        version: u64,
        bounds: DescriptorBounds,
        senders: &[(&str, TypeId)],
        projections: Vec<Option<BankProjection>>,
    ) -> Result<ConfiguredComponent, DeclarationError> {
        ImplementationId::new(self.implementation.as_str())?;
        let root = StablePath::from_name(self.implementation.as_str())?;
        let reactor = ReactorSlotId::from_path(root.clone());
        let mut ports = Vec::new();
        let mut port_layout = PortLayout::default();
        let mut actions = Vec::new();
        let mut fields = BTreeMap::new();
        u32::try_from(self.fields.len() + 2)?;
        let mut children = Children::default();
        let mut banks = BankIndex::new();
        for ((key, field), projection) in
            tinymap::TinyMapRef::<DeclaredField, _>::from_slice(&self.fields)
                .iter()
                .zip(&projections)
        {
            let name = field.name();
            if let Some(projection) = projection {
                let member = projection.member;
                if member.total() as usize > self.fields.len() {
                    return Err(DeclarationError::InvalidBank(projection.base.to_string()));
                }
                let members = banks
                    .entry(&projection.base)
                    .or_insert_with(|| bank_slots(member));
                if members.len() != member.total() as usize
                    || members[position(member)].replace(name).is_some()
                {
                    return Err(DeclarationError::InvalidBank(projection.base.to_string()));
                }
            }
            if matches!(
                field,
                ReactorField::Child(_) | ReactorField::ScopedChild(..)
            ) {
                children.insert(
                    key,
                    ChildDefinition {
                        name: name.into(),
                        projection: projection.clone(),
                        mode: match field {
                            ReactorField::ScopedChild(_, mode) => Some(mode.as_str().into()),
                            _ => None,
                        },
                    },
                );
            }
            if matches!(name, "startup" | "shutdown" | "__startup" | "__shutdown")
                || fields.insert(name, field).is_some()
            {
                return Err(DeclarationError::DuplicateField(name.into()));
            }
            match field {
                ReactorField::ChildInput(_, _) | ReactorField::ChildOutput(_, _) => {
                    let valid = self
                        .child_port(name)
                        .is_some_and(|(_, port)| port.split('.').all(|part| !part.is_empty()));
                    if !valid {
                        return Err(DeclarationError::InvalidChild(name.into()));
                    }
                    continue;
                }
                ReactorField::Child(_) | ReactorField::ScopedChild(..)
                    if name.split('.').any(str::is_empty) =>
                {
                    return Err(DeclarationError::InvalidChild(name.into()));
                }
                ReactorField::Deadline(..)
                | ReactorField::Modes(..)
                | ReactorField::ScopedChild(..)
                | ReactorField::Child(_) => {
                    root.append_name(name)?;
                    continue;
                }
                _ => {}
            }
            let path = root.append_name(name)?;
            match field {
                ReactorField::Logical(_, nanos, _, _)
                | ReactorField::Physical(_, nanos, _, _)
                | ReactorField::ScopedTimer(_, nanos, ..)
                | ReactorField::Timer(_, nanos)
                | ReactorField::Periodic(_, nanos, _) => {
                    if let ReactorField::Periodic(_, _, period)
                    | ReactorField::ScopedTimer(_, _, Some(period), _) = field
                    {
                        if *period == 0 || i64::try_from(*period).is_err() {
                            return Err(DeclarationError::TimerRange(name.into()));
                        }
                    }
                    i64::try_from(*nanos).map_err(|_| DeclarationError::TimerRange(name.into()))?;
                    actions.push(ActionSlot {
                        id: ActionSlotId::from_path(path),
                        reactor: reactor.clone(),
                    });
                }
                _ => {
                    let direction = if matches!(field, ReactorField::Input(..)) {
                        PortDirection::Input
                    } else {
                        PortDirection::Output
                    };
                    port_layout.push(
                        name,
                        direction,
                        field.schema().expect("public port schema"),
                        projection.as_ref(),
                    )?;
                    ports.push(PortSlot {
                        id: PortSlotId::from_path(port_path(&root, name)?),
                        reactor: reactor.clone(),
                        direction,
                    });
                }
            }
        }
        let mut initial = None;
        for field in &self.fields {
            if let ReactorField::Modes(_, name) = field {
                if initial.replace(name.as_str()).is_some() {
                    return Err(DeclarationError::Modes("multiple mode groups"));
                }
            }
        }
        let mut names = BTreeSet::from_iter(initial);
        for field in &self.fields {
            if let ReactorField::ScopedTimer(_, _, _, mode)
            | ReactorField::ScopedChild(_, mode)
            | ReactorField::Logical(_, _, Some(mode), _)
            | ReactorField::Physical(_, _, Some(mode), _) = field
            {
                names.insert(mode.as_str());
            }
        }
        let mut reactions = Vec::new();
        let mut relationships = Vec::new();
        let mut inherited = BTreeMap::new();
        for body in &self.reactions {
            if let Some((_, DeadlineMiss::Handler(name))) = &body.deadline {
                let valid = self.reactions.iter().any(|h| {
                    h.name == *name
                        && h.deadline.is_none()
                        && h.triggers.is_empty()
                        && h.mode == body.mode
                });
                if !valid || inherited.insert(name, &body.triggers).is_some() {
                    return Err(DeclarationError::Access {
                        reaction: body.name.clone(),
                        role: "deadline handler",
                        field: name.clone(),
                    });
                }
            }
        }
        for (&name, members) in &banks {
            if members.values().any(Option::is_none) || fields.contains_key(name) {
                return Err(DeclarationError::InvalidBank(name.into()));
            }
        }
        for method in &self.reactions {
            let id = ReactionSlotId::from_path(root.append_name(method.name.as_str())?);
            method.resolve(
                &fields,
                &banks,
                &root,
                &id,
                &mut relationships,
                inherited.get(&method.name).map(|v| v.as_slice()),
            )?;
            let mut add = |name: &str, kind, mode_transition| -> Result<(), DeclarationError> {
                relationships.push(DescriptorRelationship {
                    reaction: id.clone(),
                    kind,
                    target: Target::Mode(ModeSlotId::from_path(root.append_name(name)?)),
                    mode_transition,
                    declaration_position: 0,
                });
                Ok(())
            };
            if let Some(scope) = &method.mode {
                names.insert(scope);
                add(scope, Kind::Scope, None)?;
            }
            let mut transitions = method.transitions();
            if let Some((target, kind)) = transitions.next() {
                if transitions.next().is_some() {
                    return Err(DeclarationError::Modes(
                        "multiple transitions in one reaction",
                    ));
                }
                names.insert(target);
                add(target, Kind::Mode, Some(kind))?;
            }
            reactions.push(ReactionSlot {
                id,
                reactor: reactor.clone(),
                declaration_position: reactions.len().try_into()?,
                external_effect: method.external_effect,
            });
        }
        if initial.is_none() && !names.is_empty() {
            return Err(DeclarationError::Modes("missing mode group"));
        }
        let mut modes = Vec::new();
        for name in names {
            modes.push(ModeSlot {
                id: ModeSlotId::from_path(root.append_name(name)?),
                reactor: reactor.clone(),
                parent: None,
                initial: Some(name) == initial,
            });
        }
        let mut slots = Vec::with_capacity(senders.len());
        for &(path, payload) in senders {
            if !matches!(fields.get(path), Some(ReactorField::Physical(_, _, _, schema)) if schema.local == payload)
            {
                return Err(DeclarationError::InvalidSender(path.into()));
            }
            slots.push(ActionSlotId::from_path(root.append_name(path)?));
        }
        let descriptor = ComponentDescriptor::try_new(
            ContractId::new(self.contract.as_str())?,
            version,
            COMPONENT_DESCRIPTOR_MACRO_ABI,
            vec![ReactorSlot {
                id: reactor,
                parent: None,
                capabilities: (!slots.is_empty()).then_some(crate::InitializerCapabilities {
                    actions: slots,
                    source: None,
                    output_observer: false,
                    clock_control: false,
                }),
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
            bounds,
        )?;
        Ok(ConfiguredComponent::validated(
            self,
            descriptor,
            port_layout,
            children,
        ))
    }
}

impl ReactionDeclaration {
    /// Validate reaction access and record relationships to descriptor slots.
    fn resolve(
        &self,
        fields: &BTreeMap<&str, &ReactorField>,
        banks: &BankIndex<'_>,
        root: &StablePath,
        id: &ReactionSlotId,
        relationships: &mut Vec<DescriptorRelationship>,
        inherited: Option<&[ReactionTrigger]>,
    ) -> Result<(), DeclarationError> {
        if self.triggers.is_empty() && inherited.is_none() {
            return Err(DeclarationError::MissingTrigger(self.name.clone()));
        }
        let invalid = |role, name: &str| DeclarationError::Access {
            reaction: self.name.clone(),
            role,
            field: name.into(),
        };
        let mut record = |kind, target, declaration_position| {
            relationships.push(DescriptorRelationship {
                reaction: id.clone(),
                kind,
                target,
                declaration_position,
                mode_transition: None,
            });
        };
        let mut triggers = BTreeSet::new();
        for (position, trigger) in inherited.unwrap_or(&self.triggers).iter().enumerate() {
            let (name, target) = match trigger {
                ReactionTrigger::Reset if self.mode.is_some() => {
                    ("__reset", Target::Lifecycle(DescriptorLifecycle::Reset))
                }
                ReactionTrigger::Reset => return Err(invalid("unscoped reset", "reset")),
                ReactionTrigger::Startup => {
                    ("__startup", Target::Lifecycle(DescriptorLifecycle::Startup))
                }
                ReactionTrigger::Shutdown => (
                    "__shutdown",
                    Target::Lifecycle(DescriptorLifecycle::Shutdown),
                ),
                ReactionTrigger::Field(name) => {
                    let target = match fields.get(name.as_str()) {
                        Some(ReactorField::ChildOutput(_, _)) => {
                            Target::Lexical(StablePath::from_name(name.as_str())?)
                        }
                        Some(ReactorField::Input(_, _)) => {
                            Target::Port(PortSlotId::from_path(port_path(root, name)?))
                        }
                        Some(
                            ReactorField::Logical(..)
                            | ReactorField::Physical(..)
                            | ReactorField::ScopedTimer(..)
                            | ReactorField::Timer(..)
                            | ReactorField::Periodic(..),
                        ) => Target::Action(ActionSlotId::from_path(
                            root.append_name(name.as_str())?,
                        )),
                        _ => return Err(invalid("trigger", name)),
                    };
                    (name.as_str(), target)
                }
            };
            if !triggers.insert(name) {
                return Err(invalid("duplicate trigger", name));
            }
            if inherited.is_none() {
                record(Kind::Trigger, target, position.try_into()?);
            }
        }
        let mut reads = BTreeSet::new();
        let mut writes = BTreeSet::new();
        for (i, argument) in self.arguments.iter().enumerate() {
            if let ReactionArgument::Aggregate(base, width) = argument {
                let mut write = None;
                let mut payload = None;
                let projected = banks
                    .get(base.as_str())
                    .ok_or_else(|| invalid("aggregate width", base))?;
                if projected.len() != *width as usize {
                    return Err(invalid("aggregate width", base));
                }
                if *width == 0 {
                    return Err(invalid("empty aggregate", base));
                }
                for (j, path) in projected.values().enumerate() {
                    let Some(
                        member @ (ReactionArgument::OptionalRead(_) | ReactionArgument::Write(_)),
                    ) = self.arguments.get(i + 1 + j)
                    else {
                        return Err(invalid("missing lane", base));
                    };
                    let output = matches!(member, ReactionArgument::Write(_));
                    let path = path.expect("validated complete bank");
                    let schema = fields[path].schema();
                    if *write.get_or_insert(output) != output
                        || *payload.get_or_insert(schema) != schema
                        || member.name() != Some(path)
                    {
                        return Err(invalid("lane", base));
                    }
                }
            }
            let Some(name) = argument.name() else {
                continue;
            };
            if matches!(argument, ReactionArgument::Read(_))
                && (triggers.len() != 1 || !triggers.contains(name))
            {
                return Err(invalid("required input without guaranteed presence", name));
            }
            let (kind, seen) = match (argument, fields.get(name)) {
                (
                    ReactionArgument::Presence(_),
                    Some(
                        ReactorField::Logical(..)
                        | ReactorField::Physical(..)
                        | ReactorField::ScopedTimer(..)
                        | ReactorField::Timer(..)
                        | ReactorField::Periodic(..),
                    ),
                ) => (Kind::Use, &mut reads),
                (
                    ReactionArgument::Schedule(_),
                    Some(ReactorField::Logical(..) | ReactorField::Physical(..)),
                ) => (Kind::Effect, &mut writes),
                (ReactionArgument::Schedule(_), _) => return Err(invalid("schedule", name)),
                (ReactionArgument::Presence(_), _) => return Err(invalid("timer presence", name)),
                (
                    ReactionArgument::Read(_) | ReactionArgument::OptionalRead(_),
                    Some(
                        ReactorField::Logical(..)
                        | ReactorField::Physical(..)
                        | ReactorField::Input(_, _)
                        | ReactorField::ChildOutput(_, _),
                    ),
                ) => (Kind::Use, &mut reads),
                (
                    ReactionArgument::Write(_),
                    Some(ReactorField::Output(_, _) | ReactorField::ChildInput(_, _)),
                ) => (Kind::Effect, &mut writes),
                (
                    ReactionArgument::Aggregate(..)
                    | ReactionArgument::Transition(..)
                    | ReactionArgument::Tag
                    | ReactionArgument::Stop,
                    _,
                ) => continue,
                (ReactionArgument::Read(_) | ReactionArgument::OptionalRead(_), _) => {
                    return Err(invalid("read", name));
                }
                (ReactionArgument::Write(_), _) => return Err(invalid("write", name)),
            };
            if !seen.insert(name) {
                if kind == Kind::Effect {
                    return Err(invalid("duplicate write", name));
                }
                continue;
            }
            record(
                kind,
                if matches!(
                    argument,
                    ReactionArgument::Presence(_) | ReactionArgument::Schedule(_)
                ) || matches!(
                    fields.get(name),
                    Some(ReactorField::Logical(..) | ReactorField::Physical(..))
                ) {
                    Target::Action(ActionSlotId::from_path(root.append_name(name)?))
                } else if matches!(
                    fields.get(name),
                    Some(ReactorField::ChildInput(_, _) | ReactorField::ChildOutput(_, _))
                ) {
                    Target::Lexical(StablePath::from_name(name)?)
                } else {
                    Target::Port(PortSlotId::from_path(port_path(root, name)?))
                },
                (seen.len() - 1).try_into()?,
            );
        }
        Ok(())
    }
}
