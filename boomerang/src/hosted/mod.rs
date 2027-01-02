//! Bind reactor declarations to live state and hosted execution.
//! Reject unsupported capabilities before any initializer runs.
//!
//! A runtime-compiled application binds the compiled schedule to local Rust factories.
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
    CompiledApplication, CompiledSchedule, HostedInitialize, Pacing, Registration,
    RunConfiguration, RunOptions, SenderBindings,
};
pub(crate) use execution::Inputs;
mod execution;
pub use execution::{run, Run};

#[cfg(feature = "replay")]
pub(crate) use boomerang_replay::PlaybackMode as Playback;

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
    /// Invoke the implementation-local method selected when the call was bound.
    fn call(&mut self, method: MethodIndex, frame: &Frame<'_>) -> InvocationResult;
    /// Transfers ownership of the concrete state for downcasting.
    fn into_state(self: Box<Self>) -> Box<dyn Any>;
    /// Borrows the concrete state for inspection.
    fn state(&self) -> &dyn Any;
}
impl<I: ReactorImplementation> InstanceState for I {
    fn call(&mut self, method: MethodIndex, frame: &Frame<'_>) -> InvocationResult {
        self.invoke(method, frame)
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
/// A symbol supplied by one Rust implementation.
enum ExportedBinding {
    /// State, action or port binding.
    Resource(BindingKind),
    /// Only callbacks need dispatch metadata.
    Reaction(Box<ExportedMethod>),
}

/// Retain only the signature checks and dispatch data needed by the host.
struct ExportedMethod {
    /// Authored name for compatibility checks.
    id: &'static str,
    /// Dispatch position in the implementation.
    index: MethodIndex,
    /// Whether the callback declares external effects.
    effect: bool,
    /// Access modes in signature order.
    roles: Box<[Role]>,
}

/// Executable factory and its independently collected exports.
pub type Export = TypedExport<HostedValue>;

/// An executable export paired with the application's payload set.
pub struct TypedExport<V: PayloadSet> {
    /// Selects the payload set for this export.
    payloads: PhantomData<V>,
    /// Checks the concrete implementation against child selections.
    implementation: TypeId,
    /// Child declarations from the configured plan.
    children: tinymap::TinyMap<plan::ChildKey, plan::Instance>,
    /// Declaration and storage bounds for preflight comparisons.
    identity: (std::sync::Arc<ReactorDeclaration>, DescriptorBounds),
    /// Resolve each symbol once when linking the export to the image.
    symbols: BTreeMap<String, ExportedBinding>,
    /// Whether this initializer requires native pacing.
    requires_clock: bool,
    /// Owns the configuration until the factory runs after preflight.
    initialize: Box<dyn FnOnce(Option<ExecutionClock>) -> Result<Callback>>,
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
        Self::from_plan::<I>(
            (contract, 1),
            implementation,
            config,
            bounds,
            move |config, _| factory(config),
            false,
            plan,
        )
        .map(|(_, export, _)| export)
    }

    /// Derives the compiler component and deferred factory from one plan.
    fn from_plan<I: ReactorImplementation + Send>(
        (contract, version): (&str, u64),
        implementation: &str,
        config: <I::Declaration as super::Reactor>::Config,
        bounds: DescriptorBounds,
        factory: impl FnOnce(
                <I::Declaration as super::Reactor>::Config,
                Option<ExecutionClock>,
            ) -> Result<I, Error>
            + 'static,
        requires_clock: bool,
        plan: plan::Plan,
    ) -> Result<(
        ConfiguredComponent,
        Self,
        tinymap::TinyMap<plan::ChildKey, crate::builder::authoring::ChildHandle>,
    )>
    where
        <I::Declaration as super::Reactor>::Config: 'static,
    {
        let projection = crate::builder::authoring::project(
            &plan,
            contract,
            implementation,
            V::schema_for::<I::Declaration>,
        )
        .map_err(anyhow::Error::msg)?;
        let component = projection
            .reactor
            .resolve_version(version, bounds, I::SENDERS)?;
        let identity = (component.shared_declaration(), bounds);
        if let crate::builder::DescriptorBound::Known(bytes) = bounds.state_bytes {
            ensure!(
                core::mem::size_of::<I>() as u64 <= bytes,
                "state exceeds declared bound"
            );
        }
        let root = StablePath::from_name(implementation)?;
        let state = BindingKind::StateInitializer;
        let mut symbols = BTreeMap::from([(
            direct_binding_symbol(state, &root),
            ExportedBinding::Resource(state),
        )]);
        for f in plan.fields() {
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
                ExportedBinding::Resource(kind),
            );
        }
        for m in plan
            .methods()
            .flat_map(|m| core::iter::once(m).chain(m.handler()))
        {
            let symbol = direct_binding_symbol(BindingKind::Reaction, &root.append_name(m.id())?);
            ensure!(m.owner() == TypeId::of::<I>(), "wrong implementation");
            symbols.insert(
                symbol,
                ExportedBinding::Reaction(Box::new(ExportedMethod {
                    id: m.id(),
                    index: m.index(),
                    effect: m.effect(),
                    roles: m.args().iter().map(|(_, role)| *role).collect(),
                })),
            );
        }
        let initialize = Box::new(move |clock| -> Result<Callback> {
            Ok(Box::new(
                factory(config, clock).map_err(anyhow::Error::msg)?,
            ))
        });
        Ok((
            component,
            Self {
                payloads: PhantomData,
                identity,
                implementation: TypeId::of::<I>(),
                children: plan.into_children(),
                symbols,
                requires_clock,
                initialize,
            },
            projection.children,
        ))
    }
}

/// The native pool owns one type-erased value per publication.
pub struct HostedValue(pub(crate) Box<dyn Any + Send + Sync>);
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
