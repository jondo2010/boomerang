//! Bank declarations and callback expansion shared by both authoring frontends.
use super::reactor::Registration;
use super::{ChildHandle, FieldHandle, InputPort, OutputPort, ReactionBuilder, ReactorBuilder};
use crate::compiler::{
    BankMember, DeclarationError, PayloadSchema, ReactionArgument, ReactionTrigger, ReactorField,
};
use std::sync::Arc;

/// An ordered bank of typed handles from one reactor definition.
/// Index the bank to select a scalar member or pass the entire bank to a reaction.
#[derive(Debug, PartialEq, Eq)]
pub struct Bank<T> {
    /// Logical name of the aggregate callback parameter.
    pub(super) name: Arc<str>,
    /// Members in numeric order.
    members: Vec<T>,
}

impl<T> std::ops::Deref for Bank<T> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        &self.members
    }
}

/// The aggregate path and the position of a field in that aggregate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BankProjection {
    /// Path with only the projected index removed.
    pub base: Arc<str>,
    /// Zero-based position of the indexed field in the dotted path.
    pub(crate) segment: usize,
    /// Validated bank index and width.
    pub member: BankMember,
}

impl BankProjection {
    /// Materialize the indexed name at the declared field, preserving outer child indices.
    pub(crate) fn path(&self) -> String {
        let end = self
            .base
            .match_indices('.')
            .nth(self.segment)
            .map_or(self.base.len(), |(offset, _)| offset);
        let (prefix, suffix) = self.base.split_at(end);
        format!("{prefix}[{}]{suffix}", self.member.index())
    }

    /// Create one member of a manual declaration.
    pub(crate) fn new(
        base: Arc<str>,
        segment: usize,
        index: usize,
        width: usize,
    ) -> Result<Self, DeclarationError> {
        let member = BankMember::new(index.try_into()?, width.try_into()?)
            .map_err(|_| DeclarationError::InvalidBank(base.to_string()))?;
        Ok(Self {
            base,
            segment,
            member,
        })
    }
}

/// A bankable resource after the frontend resolves the Rust payload type.
#[derive(Clone, Copy)]
pub(crate) enum BankResource<'a> {
    /// Public input of this reactor.
    Input(PayloadSchema),
    /// Public output of this reactor.
    Output(PayloadSchema),
    /// Input on a child, writable by this reactor.
    ChildInput(PayloadSchema),
    /// Output on a child, readable by this reactor.
    ChildOutput(PayloadSchema),
    /// Child reactor with its optional parent mode.
    Child(Option<&'a str>),
}

impl BankResource<'_> {
    /// Create the concrete descriptor field for a scalar or indexed member.
    pub(super) fn field(self, name: String) -> ReactorField {
        match self {
            Self::Input(schema) => ReactorField::Input(name, schema),
            Self::Output(schema) => ReactorField::Output(name, schema),
            Self::ChildInput(schema) => ReactorField::ChildInput(name, schema),
            Self::ChildOutput(schema) => ReactorField::ChildOutput(name, schema),
            Self::Child(None) => ReactorField::Child(name),
            Self::Child(Some(mode)) => ReactorField::ScopedChild(name, mode.into()),
        }
    }
}

impl ReactorBuilder {
    /// Declare a nonempty bank of inputs with one payload schema.
    pub fn input_bank<T: 'static>(
        &mut self,
        name: &str,
        schema: &'static str,
        width: usize,
    ) -> Result<Bank<InputPort<T>>, DeclarationError> {
        self.bank(
            name,
            width,
            BankResource::Input(PayloadSchema::of::<T>(schema)),
            Registration::input,
        )
    }

    /// Declare a nonempty bank of outputs with one payload schema.
    pub fn output_bank<T: 'static>(
        &mut self,
        name: &str,
        schema: &'static str,
        width: usize,
    ) -> Result<Bank<OutputPort<T>>, DeclarationError> {
        self.bank(
            name,
            width,
            BankResource::Output(PayloadSchema::of::<T>(schema)),
            Registration::output,
        )
    }

    /// Declare children in numeric order. Supply each configuration during tree installation.
    pub fn child_bank(
        &mut self,
        name: &str,
        width: usize,
    ) -> Result<Bank<ChildHandle>, DeclarationError> {
        self.bank(name, width, BankResource::Child(None), Registration::child)
    }

    /// Register each lane in source order. Configured groups can interleave several banks.
    pub(crate) fn register_bank_member(
        &mut self,
        resource: BankResource<'_>,
        projection: BankProjection,
    ) -> Result<Registration, DeclarationError> {
        let field = resource.field(projection.path());
        self.insert(field, Some(projection))
    }

    /// Manual banks contain one field per member and share one payload declaration.
    fn bank<T>(
        &mut self,
        name: &str,
        width: usize,
        resource: BankResource<'_>,
        handle: fn(Registration) -> T,
    ) -> Result<Bank<T>, DeclarationError> {
        if name.is_empty() || name.contains(['[', ']']) || width == 0 {
            return Err(DeclarationError::InvalidBank(name.into()));
        }
        u32::try_from(width)?;
        let segment = name.matches('.').count();
        let name: Arc<str> = name.into();
        let members = (0..width)
            .map(|i| {
                let projection = BankProjection::new(name.clone(), segment, i, width)?;
                self.register_bank_member(resource, projection).map(handle)
            })
            .collect::<Result<_, _>>()?;
        Ok(Bank { name, members })
    }
}

impl<T> Bank<T> {
    /// Start a bank in the resource table of a resolved plan.
    pub(super) fn projected(projection: &BankProjection) -> Self {
        Self {
            name: projection.base.clone(),
            members: Vec::new(),
        }
    }

    /// Collector traversal must preserve numeric order even for interleaved port groups.
    pub(super) fn push(&mut self, projection: &BankProjection, field: T) -> Result<(), String> {
        if self.members.len() != projection.member.index() as usize {
            return Err(format!("out-of-order bank member in {}", self.name));
        }
        self.members.push(field);
        Ok(())
    }

    /// Each member activates the same reaction.
    pub(super) fn triggers(
        &self,
        triggers: &mut Vec<ReactionTrigger<FieldHandle>>,
        field: impl Fn(&T) -> FieldHandle,
    ) {
        triggers.extend(self.iter().map(field).map(ReactionTrigger::Field));
    }

    /// Keep one callback parameter while expanding individual scheduler slots.
    pub(super) fn argument(
        &self,
        arguments: &mut Vec<ReactionArgument<FieldHandle>>,
        field: impl Fn(&T) -> FieldHandle,
        access: fn(FieldHandle) -> ReactionArgument<FieldHandle>,
    ) {
        let width = u32::try_from(self.len()).expect("validated bank width");
        arguments.push(ReactionArgument::Aggregate(self.name.to_string(), width));
        arguments.extend(self.iter().map(field).map(access));
    }
}

impl ReactionBuilder<'_> {
    /// Activate this reaction when any member receives a value.
    pub fn trigger_bank<T>(mut self, inputs: &Bank<InputPort<T>>) -> Self {
        inputs.triggers(&mut self.reaction.triggers, InputPort::field);
        self
    }

    /// Read one argument with a position for every input, including absent values.
    pub fn read_bank<T>(mut self, inputs: &Bank<InputPort<T>>) -> Self {
        inputs.argument(
            &mut self.reaction.arguments,
            InputPort::field,
            ReactionArgument::OptionalRead,
        );
        self
    }

    /// Grant one callback argument access to every output in numeric order.
    pub fn write_bank<T>(mut self, outputs: &Bank<OutputPort<T>>) -> Self {
        outputs.argument(
            &mut self.reaction.arguments,
            OutputPort::field,
            ReactionArgument::Write,
        );
        self
    }
}
