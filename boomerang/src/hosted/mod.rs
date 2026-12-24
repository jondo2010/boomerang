//! Bind reactor declarations to live state and hosted execution.
//! Reject unsupported capabilities before any initializer runs.
//!
//! A live application binds the compiled schedule to local Rust factories.
//! The host supplies input endpoints, storage and a runner that waits between scheduler turns.
//! Each run consumes its own configuration. A schedule can serve several compatible configurations.

use super::{plan::build, *};
use crate::builder::{compiler::*, DescriptorBounds};
use anyhow::{bail, ensure, Result};
use boomerang_runtime_types::image::*;
use std::collections::BTreeMap;

pub use boomerang_hosted::StorageLimits;
mod application;
pub(crate) use application::LiveBindings;
pub use application::{
    CompiledApplication, CompiledSchedule, Pacing, PhysicalSender, Registration, RunConfiguration,
    RunOptions,
};
pub(crate) use execution::Inputs;
mod execution;
pub use execution::{run, Run};

/// Rejects unsupported initializer capabilities before state construction.
fn check_requirements<I: Initialize>(
    name: &str,
    config: &<I::Declaration as crate::Reactor>::Config,
) -> Result<()> {
    if let Some(required) = I::hosted_requirements(config) {
        ensure!(
            required.actions.is_empty() && required.source.is_none() && !required.clock_control && !required.output_observer,
            "unsupported initializer for {name}: action handles, source admission, manual clocks and passive output observation are unavailable"
        );
    }
    Ok(())
}

/// Erases reactor types for dispatch across heterogeneous instances.
trait InstanceState {
    /// Invokes a method with the current values and command sink.
    fn call(
        &mut self,
        method: &plan::Method,
        values: &[(&str, &dyn Any)],
        sink: &dyn Sink,
        info: Info,
    ) -> ReactionResult;
    /// Transfers ownership of the concrete state for downcasting.
    fn into_state(self: Box<Self>) -> Box<dyn Any>;
    /// Borrows the concrete state for inspection.
    fn state(&self) -> &dyn Any;
}
impl<I: ReactorImplementation> InstanceState for I {
    fn call(
        &mut self,
        method: &plan::Method,
        values: &[(&str, &dyn Any)],
        sink: &dyn Sink,
        info: Info,
    ) -> ReactionResult {
        method.call_with(self, values, sink, info)
    }
    fn into_state(self: Box<Self>) -> Box<dyn Any> {
        self
    }
    fn state(&self) -> &dyn Any {
        self
    }
}
/// Owns a reactor instance that can move to a worker.
type Callback = Box<dyn InstanceState + Send>;
/// Executable factory and its independently collected exports.
pub type Export = TypedExport<HostedValue>;

/// An executable export paired with the application's payload set.
pub struct TypedExport<V: PayloadSet> {
    /// Selects the payload set for this export.
    payloads: PhantomData<V>,
    /// Checks the concrete implementation against child selections.
    implementation: TypeId,
    /// Child declarations from the configured plan.
    children: Vec<plan::Instance>,
    /// Declaration and storage bounds for preflight comparisons.
    identity: (ReactorDeclaration, DescriptorBounds),
    /// Maps each exported symbol to its binding category.
    symbols: BTreeMap<String, BindingKind>,
    /// Resolves reaction and handler symbols to callable methods.
    methods: BTreeMap<String, plan::Method>,
    /// Owns the configuration until the factory runs after preflight.
    initialize: Box<dyn FnOnce() -> Result<Callback>>,
}
impl<V: PayloadSet> TypedExport<V> {
    /// Resolve the actual target implementation. Defer construction until after preflight.
    pub fn new<I: Initialize + Send>(
        contract: &str,
        implementation: &str,
        config: <I::Declaration as super::Reactor>::Config,
        bounds: DescriptorBounds,
    ) -> Result<Self>
    where
        <I::Declaration as super::Reactor>::Config: 'static,
    {
        check_requirements::<I>(implementation, &config)?;
        Self::with_factory::<I>(contract, implementation, config, bounds, I::initialize)
    }
    /// Supply an ordinary constructor or a closure that owns target-only resources.
    /// All instances pass preflight before the runner calls the first factory.
    pub fn with_factory<I: ReactorImplementation + Send>(
        contract: &str,
        implementation: &str,
        config: <I::Declaration as super::Reactor>::Config,
        bounds: DescriptorBounds,
        factory: impl FnOnce(<I::Declaration as super::Reactor>::Config) -> Result<I, Error> + 'static,
    ) -> Result<Self>
    where
        <I::Declaration as super::Reactor>::Config: 'static,
    {
        let plan = build::<I>(&config).map_err(anyhow::Error::msg)?;
        Self::from_plan::<I>(contract, implementation, config, bounds, factory, plan)
            .map(|(_, export)| export)
    }

    /// Derives the compiler component and deferred factory from one plan.
    fn from_plan<I: ReactorImplementation + Send>(
        contract: &str,
        implementation: &str,
        config: <I::Declaration as super::Reactor>::Config,
        bounds: DescriptorBounds,
        factory: impl FnOnce(<I::Declaration as super::Reactor>::Config) -> Result<I, Error> + 'static,
        plan: plan::Plan,
    ) -> Result<(ConfiguredComponent, Self)>
    where
        <I::Declaration as super::Reactor>::Config: 'static,
    {
        let component = crate::builder::authoring::project(
            &plan,
            contract,
            implementation,
            V::schema_for::<I::Declaration>,
        )
        .map_err(anyhow::Error::msg)?
        .resolve_with_bounds(bounds)?;
        let identity = (component.declaration().clone(), bounds);
        if let crate::builder::DescriptorBound::Known(bytes) = bounds.state_bytes {
            ensure!(
                core::mem::size_of::<I>() as u64 <= bytes,
                "state exceeds declared bound"
            );
        }
        let root = StablePath::from_name(implementation)?;
        let state = BindingKind::StateInitializer;
        let mut symbols = BTreeMap::from([(direct_binding_symbol(state, &root), state)]);
        for f in plan.fields {
            if f.child.is_some() || matches!(f.kind, Kind::Modes(_) | Kind::Deadline(_)) {
                continue;
            }
            let kind = if matches!(
                f.kind,
                Kind::Physical(_) | Kind::Logical(_) | Kind::Once(_) | Kind::Timer { .. }
            ) {
                BindingKind::Action
            } else {
                BindingKind::Port
            };
            symbols.insert(
                direct_binding_symbol(kind, &component.declaration().field_path(&root, &f.path)?),
                kind,
            );
        }
        let mut methods = BTreeMap::new();
        for m in plan
            .methods
            .iter()
            .flat_map(|m| core::iter::once(m).chain(m.handler()))
            .cloned()
        {
            let symbol = direct_binding_symbol(BindingKind::Reaction, &root.append_name(m.id())?);
            symbols.insert(symbol.clone(), BindingKind::Reaction);
            methods.insert(symbol, m);
        }
        let initialize = Box::new(move || -> Result<Callback> {
            Ok(Box::new(factory(config).map_err(anyhow::Error::msg)?))
        });
        Ok((
            component,
            Self {
                payloads: PhantomData,
                identity,
                implementation: TypeId::of::<I>(),
                children: plan.children,
                symbols,
                methods,
                initialize,
            },
        ))
    }
}

/// Compiler-owned instance and symbol order. Both consumers use this projection.
struct Layout {
    /// Required declarations and storage bounds by component.
    identities: BTreeMap<String, (ReactorDeclaration, DescriptorBounds)>,
    /// Component and symbol pairs in runtime binding order.
    bindings: Vec<(String, String)>,
    /// Parameter lists in compiled callback order.
    arguments: Vec<Vec<CallbackArgument>>,
}
impl Layout {
    /// Copies the binding contract from the compiled Enclave image.
    pub fn new(image: &OwnedEnclaveImage) -> Self {
        Self {
            identities: image
                .reactor_declarations()
                .map(|(k, v, b)| (k.to_string(), (v.clone(), b)))
                .collect(),
            bindings: image
                .required_bindings()
                .iter()
                .map(|b| (b.component().to_string(), b.symbol()))
                .collect(),
            arguments: image.callback_arguments().to_vec(),
        }
    }
}

/// The native pool owns one type-erased value per publication.
pub struct HostedValue(Box<dyn Any + Send + Sync>);
impl PayloadSet for HostedValue {
    fn schema(_: TypeId) -> Option<&'static str> {
        None
    }
    fn schema_for<D: super::Reactor>(id: TypeId) -> Option<&'static str> {
        crate::metadata::schema_for::<D>(id)
    }
    fn take(value: &mut dyn Publication) -> Result<Self, Error> {
        value.boxed().map(Self)
    }
    fn borrow(&self) -> &dyn Any {
        self.0.as_ref()
    }
}
