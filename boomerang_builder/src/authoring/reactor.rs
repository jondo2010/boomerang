//! Typed reactor declarations. Resolution uses the same validator as imports.

use super::{BankProjection, BankResource};
use crate::{
    compiler::{
        ComponentPorts, ConfiguredComponent, ContractId, DeclarationError, ImplementationId,
        Instance, PayloadSchema, ReactionArgument, ReactionDeclaration, ReactionTrigger,
        ReactorDeclaration, ReactorField, TopologyInput, TopologyOutput,
    },
    DescriptorBounds,
};
use std::{any::TypeId, marker::PhantomData};
use tinymap::HeapTinyMapBuilder;

/// Process-local issuer of the field and port handles for one reactor definition.
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub(crate) struct DefinitionOwner(std::num::NonZeroU64);

tinymap::key_type!(
    /// Public port order in one declaration. Lowering can merge several ports into one image slot.
    pub(crate) DeclaredPort
);

tinymap::key_type!(
    /// All resources in declaration order, including private fields and child ports.
    pub(crate) DeclaredField
);

/// A resource in one definition. Only public ports also have an installed endpoint.
#[derive(Clone, Copy, Debug)]
pub struct FieldHandle {
    /// Check ownership before accepting a reaction.
    owner: DefinitionOwner,
    /// Position in the full resource table.
    key: DeclaredField,
}

/// A scalar child or one member of a child bank.
#[derive(Clone, Copy, Debug)]
pub struct ChildHandle {
    /// Parent resource key, independent of the installed instance.
    pub(super) field: FieldHandle,
}

impl ChildHandle {
    /// Accept the key only for installations of its issuing definition.
    pub(crate) fn key_in(&self, component: &ConfiguredComponent) -> Option<DeclaredField> {
        (component.definition_owner? == self.field.owner).then_some(self.field.key)
    }
}

/// An input in a reactor definition, reusable for each installation of that definition.
#[derive(Debug)]
pub struct InputPort<T> {
    /// Origin and position of this port.
    port: PortRef,
    /// Preserve the declared payload type.
    payload: PhantomData<fn(T) -> T>,
}

/// An output in a reactor definition, reusable for each installation of that definition.
#[derive(Debug)]
pub struct OutputPort<T> {
    /// Origin and position of this port.
    port: PortRef,
    /// Preserve the declared payload type.
    payload: PhantomData<fn(T) -> T>,
}

impl<T> InputPort<T> {
    /// Reference this input in a complete reaction signature.
    pub fn field(&self) -> FieldHandle {
        self.port.field
    }
}

impl<T> OutputPort<T> {
    /// Reference this output in a complete reaction signature.
    pub fn field(&self) -> FieldHandle {
        self.port.field
    }
}

/// Keys from different definitions can have identical positions.
#[derive(Debug)]
struct PortRef {
    /// Resource used by the callback signature.
    field: FieldHandle,
    /// Key issued by the definition's port table.
    key: DeclaredPort,
}

/// Keys issued together when one resource enters the declaration.
pub(crate) struct Registration {
    /// Every resource participates in the field table.
    pub(super) field: FieldHandle,
    /// Only public endpoints participate in the port table.
    port: Option<DeclaredPort>,
}

impl Registration {
    /// Bind a public port to its endpoint position.
    fn port(self) -> PortRef {
        PortRef {
            field: self.field,
            key: self.port.expect("registered public port"),
        }
    }

    /// Retain the input payload type for the manual API.
    pub(super) fn input<T>(self) -> InputPort<T> {
        InputPort {
            port: self.port(),
            payload: PhantomData,
        }
    }

    /// Retain the output payload type for the manual API.
    pub(super) fn output<T>(self) -> OutputPort<T> {
        OutputPort {
            port: self.port(),
            payload: PhantomData,
        }
    }

    /// Carry the issuing definition into child installation.
    pub(super) fn child(self) -> ChildHandle {
        ChildHandle { field: self.field }
    }
}

/// Declare a reactor with typed public ports and reactions.
pub struct ReactorBuilder {
    /// Identity retained across resolution and repeated installation.
    owner: DefinitionOwner,
    /// Stable interface identity.
    contract: ContractId,
    /// Stable implementation identity.
    implementation: ImplementationId,
    /// Resources in source order.
    fields: HeapTinyMapBuilder<DeclaredField, (ReactorField, Option<BankProjection>)>,
    /// Public port order excludes private fields and child interfaces.
    ports: HeapTinyMapBuilder<DeclaredPort, DeclaredField>,
    /// Completed reactions in source order.
    reactions: Vec<ReactionDeclaration<FieldHandle>>,
}

impl ReactorBuilder {
    /// Start a definition. The same definition can supply several instances.
    pub fn new(contract: &str, implementation: &str) -> Result<Self, DeclarationError> {
        Ok(Self {
            owner: DefinitionOwner(crate::compiler::new_owner()),
            contract: ContractId::new(contract)?,
            implementation: ImplementationId::new(implementation)?,
            fields: HeapTinyMapBuilder::heap(),
            ports: HeapTinyMapBuilder::heap(),
            reactions: Vec::new(),
        })
    }

    /// Declare an input with a stable payload schema key.
    pub fn input<T: 'static>(
        &mut self,
        name: &str,
        schema: &'static str,
    ) -> Result<InputPort<T>, DeclarationError> {
        let resource = BankResource::Input(PayloadSchema::of::<T>(schema));
        Ok(self.register(name, resource, None)?.input())
    }

    /// Declare an output with a stable payload schema key.
    pub fn output<T: 'static>(
        &mut self,
        name: &str,
        schema: &'static str,
    ) -> Result<OutputPort<T>, DeclarationError> {
        let resource = BankResource::Output(PayloadSchema::of::<T>(schema));
        Ok(self.register(name, resource, None)?.output())
    }

    /// Declare a direct child. Use this handle for each installation of the parent.
    pub fn child(&mut self, name: &str) -> Result<ChildHandle, DeclarationError> {
        Ok(self
            .register(name, BankResource::Child(None), None)?
            .child())
    }

    /// Register an erased scalar or one structurally selected member.
    pub(super) fn register(
        &mut self,
        name: &str,
        resource: BankResource<'_>,
        projection: Option<&BankProjection>,
    ) -> Result<Registration, DeclarationError> {
        match projection {
            Some(p) => self.register_bank_member(resource, p.clone()),
            None => self.insert(resource.field(name.into()), None),
        }
    }

    /// Declare a resource from a configured frontend, including timers, actions and child ports.
    /// Use [Self::input] or [Self::output] for typed endpoint projection.
    pub fn field(&mut self, field: ReactorField) -> Result<FieldHandle, DeclarationError> {
        Ok(self.insert(field, None)?.field)
    }

    /// Preserve public port order even when a frontend mixes typed and erased fields.
    pub(super) fn insert(
        &mut self,
        field: ReactorField,
        projection: Option<BankProjection>,
    ) -> Result<Registration, DeclarationError> {
        if projection.is_none() && field.name().contains(['[', ']']) {
            return Err(DeclarationError::InvalidBank(field.name().into()));
        }
        let public = matches!(field, ReactorField::Input(..) | ReactorField::Output(..));
        let key = self.fields.try_insert((field, projection))?;
        let port = public.then(|| self.ports.try_insert(key)).transpose()?;
        Ok(Registration {
            field: FieldHandle {
                owner: self.owner,
                key,
            },
            port,
        })
    }

    /// Register a complete callback signature after checking its resource handles.
    pub fn add_reaction(
        &mut self,
        reaction: ReactionDeclaration<FieldHandle>,
    ) -> Result<(), DeclarationError> {
        let triggers = reaction.triggers.iter().filter_map(|t| match t {
            ReactionTrigger::Field(field) => Some(field),
            _ => None,
        });
        let arguments = reaction
            .arguments
            .iter()
            .filter_map(ReactionArgument::field);
        if triggers
            .chain(arguments)
            .any(|field| self.owner != field.owner)
        {
            return Err(DeclarationError::ForeignPort);
        }
        self.reactions.push(reaction);
        Ok(())
    }

    /// Start a stateless reaction. Call [ReactionBuilder::finish] to register it.
    pub fn reaction(&mut self, name: &str) -> ReactionBuilder<'_> {
        ReactionBuilder {
            reactor: self,
            reaction: ReactionDeclaration {
                mutable: false,
                priority: 0,
                mode: None,
                deadline: None,
                external_effect: None,
                name: name.into(),
                triggers: Vec::new(),
                arguments: Vec::new(),
            },
        }
    }

    /// Validate the declaration and retain the port domain for typed installation.
    pub fn resolve_with_bounds(
        self,
        bounds: DescriptorBounds,
    ) -> Result<ConfiguredComponent, DeclarationError> {
        self.resolve_version(1, bounds, &[])
    }

    /// Validate the selected contract version and physical sender payloads.
    pub fn resolve_version(
        self,
        version: u64,
        bounds: DescriptorBounds,
        senders: &[(&str, TypeId)],
    ) -> Result<ConfiguredComponent, DeclarationError> {
        let fields = self.fields.seal();
        let reactions = self
            .reactions
            .into_iter()
            .map(|r| r.into_named(fields.as_ref()))
            .collect();
        let (fields, projections): (_, Vec<_>) = fields.into_values().unzip();
        let declaration = ReactorDeclaration {
            contract: self.contract.as_str().into(),
            implementation: self.implementation.as_str().into(),
            reactions,
            fields,
        };
        let mut component = declaration.resolve_projected(version, bounds, senders, projections)?;
        component.definition_owner = Some(self.owner);
        Ok(component)
    }
}

impl ReactionDeclaration<FieldHandle> {
    /// Materialize names only at the common descriptor validation boundary.
    fn into_named(
        self,
        fields: tinymap::TinyMapRef<'_, DeclaredField, (ReactorField, Option<BankProjection>)>,
    ) -> ReactionDeclaration {
        let name = |field: FieldHandle| fields[field.key].0.name().to_owned();
        use ReactionArgument as A;
        use ReactionTrigger as T;
        ReactionDeclaration {
            name: self.name,
            mutable: self.mutable,
            priority: self.priority,
            mode: self.mode,
            deadline: self.deadline,
            external_effect: self.external_effect,
            triggers: self
                .triggers
                .into_iter()
                .map(|t| match t {
                    T::Field(f) => T::Field(name(f)),
                    T::Startup => T::Startup,
                    T::Shutdown => T::Shutdown,
                    T::Reset => T::Reset,
                })
                .collect(),
            arguments: self
                .arguments
                .into_iter()
                .map(|a| match a {
                    A::Read(f) => A::Read(name(f)),
                    A::OptionalRead(f) => A::OptionalRead(name(f)),
                    A::Write(f) => A::Write(name(f)),
                    A::Presence(f) => A::Presence(name(f)),
                    A::Schedule(f) => A::Schedule(name(f)),
                    A::Tag => A::Tag,
                    A::Stop => A::Stop,
                    A::Transition(mode, kind) => A::Transition(mode, kind),
                    A::Aggregate(base, width) => A::Aggregate(base, width),
                })
                .collect(),
        }
    }
}

/// Collect the ordered parameters and triggers of one reaction.
#[must_use = "call finish to register this reaction"]
pub struct ReactionBuilder<'a> {
    /// Definition that issues all valid port handles.
    reactor: &'a mut ReactorBuilder,
    /// Pending signature, private until finish succeeds.
    pub(super) reaction: ReactionDeclaration<FieldHandle>,
}

impl ReactionBuilder<'_> {
    /// Activate the reaction when this input receives a value.
    pub fn trigger<T>(mut self, input: &InputPort<T>) -> Self {
        self.reaction
            .triggers
            .push(ReactionTrigger::Field(input.field()));
        self
    }

    /// Require the input value as the next argument.
    pub fn read<T>(mut self, input: &InputPort<T>) -> Self {
        self.reaction
            .arguments
            .push(ReactionArgument::Read(input.field()));
        self
    }

    /// Grant the next argument permission to publish to this output.
    pub fn write<T>(mut self, output: &OutputPort<T>) -> Self {
        self.reaction
            .arguments
            .push(ReactionArgument::Write(output.field()));
        self
    }

    /// Register this reaction. The reactor checks the full signature during resolution.
    pub fn finish(self) -> Result<(), DeclarationError> {
        self.reactor.add_reaction(self.reaction)
    }
}

impl Instance<ComponentPorts> {
    /// Select this instance's input from the original definition.
    pub fn input<T: 'static>(
        &self,
        input: &InputPort<T>,
    ) -> Result<TopologyInput<T>, DeclarationError> {
        self.ports
            .declared_input(input.port.field.owner, input.port.key)
    }
    /// Select this instance's output from the original definition.
    pub fn output<T: 'static>(
        &self,
        output: &OutputPort<T>,
    ) -> Result<TopologyOutput<T>, DeclarationError> {
        self.ports
            .declared_output(output.port.field.owner, output.port.key)
    }
}
