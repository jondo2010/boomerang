//! Author typed component contracts and select their implementations per deployment.
use crate::{
    builder::compiler::{
        deferred::{self, Contract},
        ComponentInstanceId, ComponentPorts, Instance, TopologyIdentity,
    },
    topology::{ComponentHandle, Connection, InterfacePorts, PortField},
    Describe, Reactor, Resource, TopologyBuilder,
};
use anyhow::Result;
use std::any::{type_name, TypeId};

#[cfg(feature = "replay")]
mod boundary;
#[cfg(feature = "mcap")]
mod inputs;
#[cfg(feature = "mcap")]
pub use inputs::{InputMode, InputProfile, InputProfiles, PreparedInputs};
#[cfg(all(feature = "replay", feature = "hosted-tracing"))]
pub(crate) mod diagnostics;
#[cfg(feature = "replay")]
pub(crate) mod validation;
#[cfg(feature = "replay")]
pub use validation::Replay;
#[cfg(feature = "replay")]
mod provider;
#[cfg(feature = "replay")]
mod replay;
#[cfg(feature = "replay")]
pub use boundary::*;
#[cfg(feature = "replay")]
pub use replay::ReplaySource;

#[cfg(feature = "replay")]
use boomerang_replay::PlaybackPlan;
#[cfg(feature = "replay")]
use replay::Adapter;
/// Ordinary declarations need no replacement adapter.
#[cfg(not(feature = "replay"))]
type Adapter = ();

/// Public interface required by an implementation.
type Interface<I> = <<I as Describe>::Declaration as Reactor>::Interface;
/// Configuration consumed by a single installation.
type Config<I> = <<I as Describe>::Declaration as Reactor>::Config;
/// Bind the selected Rust factory only when its root is included.
type Install = Box<dyn FnOnce(&mut TopologyBuilder, &str) -> Result<()>>;

/// Project Rust interface metadata without configuring the reactor.
fn contract<P: Resource + PortField + 'static>(implementation: Option<TypeId>) -> Result<Contract> {
    let mut fields = crate::topology::InterfaceFields::default();
    P::declare("", &mut fields, P::payload_key)?;
    Ok(Contract::new::<P>(
        P::interface_contract(),
        implementation,
        fields,
    )?)
}

/// Choose the stable identity used by the selected root descriptor.
pub(crate) fn identity<P: Resource>() -> (&'static str, u64) {
    P::interface_contract().unwrap_or((type_name::<P>(), 1))
}

/// Install only after the deployment selects this root.
fn installation<I: Describe>(config: Config<I>) -> Install
where
    Interface<I>: InterfacePorts,
    Config<I>: 'static,
{
    Box::new(move |app, path| {
        crate::topology::install::<I>(app, path, config, crate::topology::Identity::Interface)?;
        Ok(())
    })
}

/// Typed root declarations and logical connections.
pub struct ApplicationBuilder<Mode = Reusable> {
    /// Storage for the selected authoring mode.
    pub(crate) mode: Mode,
}

/// Repeatable declarations. Each deployment selects implementations before expansion.
pub struct Reusable {
    /// Name of the expanded application.
    name: String,
    /// Validate declarations and retain unexpanded installations.
    draft: deferred::Draft<Install, Adapter>,
    /// Issue recording selectors only for this declaration.
    #[cfg(feature = "replay")]
    streams: boomerang_replay::Streams,
}

impl ApplicationBuilder {
    /// Declare a reusable topology without configuring any reactors.
    pub fn new(name: &str) -> Result<Self> {
        Ok(Self {
            mode: Reusable {
                name: name.into(),
                draft: deferred::Draft::new(name)?,
                #[cfg(feature = "replay")]
                streams: Default::default(),
            },
        })
    }

    /// Require a named, statically shaped interface without selecting a default.
    pub fn contract<P: Resource + InterfacePorts + PortField + 'static>(
        &mut self,
        path: &str,
    ) -> Result<Instance<P::Ports>> {
        let instance = self
            .mode
            .draft
            .declare(path, contract::<P>(None)?, None, P::ports)?;
        #[cfg(feature = "persistence")]
        self.project::<P>(path, &instance)?;
        Ok(instance)
    }

    /// Supply a repeatable default for a statically shaped root.
    pub fn component<I: Describe>(
        &mut self,
        path: &str,
        config: Config<I>,
    ) -> Result<ComponentHandle<I>>
    where
        Interface<I>: InterfacePorts + PortField + 'static,
        Config<I>: Clone + 'static,
    {
        self.default_root::<I>(path, move || installation::<I>(config.clone()))
    }

    /// Configure an included root with the same factory on the build host and target.
    pub fn component_with<I: Describe>(
        &mut self,
        path: &str,
        factory: crate::topology::ConfigFactory<Config<I>>,
    ) -> Result<ComponentHandle<I>>
    where
        Interface<I>: InterfacePorts + PortField + 'static,
        Config<I>: 'static,
    {
        self.default_root::<I>(path, move || {
            Box::new(move |app, path| {
                let instance = crate::topology::install::<I>(
                    app,
                    path,
                    (factory.make)(),
                    crate::topology::Identity::Interface,
                )?;
                if let Some(binding) = app.mode.bindings.get_mut(instance.id()) {
                    binding.config = crate::builder::authoring::RootConfig::Factory(factory.path);
                }
                Ok(())
            })
        })
    }

    /// Store the installer without evaluating a default that selection can replace.
    fn default_root<I: Describe>(
        &mut self,
        path: &str,
        make: impl Fn() -> Install + 'static,
    ) -> Result<ComponentHandle<I>>
    where
        Interface<I>: InterfacePorts + PortField + 'static,
        Config<I>: 'static,
    {
        let instance = self.mode.draft.declare(
            path,
            contract::<Interface<I>>(Some(TypeId::of::<I>()))?,
            Some(Box::new(make)),
            Interface::<I>::ports,
        )?;
        #[cfg(feature = "persistence")]
        self.project::<Interface<I>>(path, &instance)?;
        Ok(instance)
    }

    /// Validate a batch of root connections together.
    pub fn connections(&mut self, items: impl IntoIterator<Item = Connection>) -> Result<()> {
        Ok(self
            .mode
            .draft
            .connect(crate::topology::connections::expand(items)?)?)
    }

    /// Freeze the application for repeated deployment.
    pub fn finish(self) -> Result<Application> {
        Ok(Application {
            name: self.mode.name,
            roots: self.mode.draft.finish()?,
            #[cfg(feature = "replay")]
            streams: self.mode.streams,
        })
    }
}

/// A reusable application with typed handles and optional default implementations.
pub struct Application {
    /// Name of each expanded topology.
    name: String,
    /// Compiler-owned root requirements and logical connections.
    roots: deferred::ApplicationDeclaration<Install, Adapter>,
    /// Origin of the logical stream selectors.
    #[cfg(feature = "replay")]
    streams: boomerang_replay::Streams,
}

impl Application {
    /// Start with all roots and their default implementations.
    pub fn deployment(&self) -> Deployment<'_> {
        Deployment {
            application: self,
            selection: self.roots.select(),
            #[cfg(feature = "replay")]
            capture: None,
            #[cfg(feature = "replay")]
            playback: PlaybackPlan::Off,
        }
    }
}

/// A single-use selection of implementations and root instances.
pub struct Deployment<'a> {
    /// Shared application declaration.
    application: &'a Application,
    /// Per-run component bindings.
    selection: deferred::Selection<'a, Install, Adapter>,
    /// Output capture is independent of input substitution.
    #[cfg(feature = "replay")]
    capture: Option<crate::Capture>,
    /// The chosen input and verification policy.
    #[cfg(feature = "replay")]
    playback: PlaybackPlan<'a, Box<validation::Setup<'a>>>,
}

impl Deployment<'_> {
    /// Replace the default with a compatible implementation for this deployment.
    pub fn bind<I: Describe>(
        mut self,
        handle: &Instance<impl Sized>,
        config: Config<I>,
    ) -> Result<Self>
    where
        Interface<I>: InterfacePorts + PortField + 'static,
        Config<I>: 'static,
    {
        self.selection.bind(
            handle,
            contract::<Interface<I>>(Some(TypeId::of::<I>()))?,
            installation::<I>(config),
        )?;
        Ok(self)
    }

    /// Select whole root trees by name. Excluded roots never configure their descendants.
    pub fn include_only<'a>(
        mut self,
        roots: impl IntoIterator<Item = &'a ComponentInstanceId>,
    ) -> Result<Self> {
        #[cfg(feature = "replay")]
        {
            anyhow::ensure!(
                !matches!(self.playback, PlaybackPlan::Isolated(..)),
                "replay already selected a boundary"
            );
        }
        self.selection.include_only(roots)?;
        Ok(self)
    }

    /// Resolve selected components into target metadata for placement and code generation.
    /// This path never constructs live state or installs hosted playback providers.
    pub fn resolve_with_bounds(
        self,
        bounds: crate::builder::DescriptorBounds,
    ) -> Result<ResolvedTopology> {
        #[cfg(feature = "replay")]
        anyhow::ensure!(
            self.capture.is_none() && matches!(self.playback, PlaybackPlan::Off),
            "capture and playback require hosted compilation"
        );
        let app = self.application;
        let mut builder = self.expand(
            TopologyBuilder::with_bounds(&app.name, bounds)?,
            |_, edge| anyhow::bail!("missing delivery for {}", edge.destination),
        )?;
        let roots = std::mem::take(&mut builder.mode.instances_by_path)
            .into_values()
            .filter(|instance| instance.id().path().segments().len() == 1)
            .map(|instance| (instance.id().clone(), instance))
            .collect();
        Ok(ResolvedTopology {
            owner: app.roots.identity(),
            graph: builder.finish()?,
            roots,
        })
    }

    /// Compile without an input replacement policy.
    #[cfg(all(feature = "hosted", not(feature = "replay")))]
    pub fn compile(self) -> Result<crate::CompiledApplication> {
        let builder = ApplicationBuilder::immediate(&self.application.name)?;
        self.expand(builder, |_, edge| {
            anyhow::bail!("missing delivery for {}", edge.destination)
        })?
        .finish()?
        .compile()
    }

    /// Project the selected implementations through the regular hosted authoring path.
    fn expand(
        self,
        mut builder: TopologyBuilder,
        replace: impl FnMut(&mut TopologyBuilder, deferred::Incoming<'_, Adapter>) -> Result<()>,
    ) -> Result<TopologyBuilder> {
        let links = self.selection.expand(
            &mut builder,
            |app, install, path| install(app, path),
            TopologyBuilder::ports,
            replace,
        )?;
        builder.mode.topology.connect_batch(links)?;
        Ok(builder)
    }
}

/// Target metadata and selected root handles for one placement.
pub struct ResolvedTopology {
    /// Issuer of the typed declaration handles.
    owner: TopologyIdentity,
    /// Expanded topology and target initializers.
    graph: crate::ConfiguredTopology,
    /// Graph-owned handles for included roots.
    roots: std::collections::BTreeMap<ComponentInstanceId, Instance<ComponentPorts>>,
}

impl ResolvedTopology {
    /// Borrow the expanded topology for placement.
    pub fn topology(&self) -> &crate::builder::compiler::ApplicationTopology {
        self.graph.topology()
    }

    /// Borrow the configured topology with target bindings.
    pub fn graph(&self) -> &crate::ConfiguredTopology {
        &self.graph
    }
    /// Consume the placement handles and transfer the graph to code generation.
    pub fn into_graph(self) -> crate::ConfiguredTopology {
        self.graph
    }
    /// Map a declaration handle to its selected instance in this graph.
    pub fn instance<P>(&self, declared: &Instance<P>) -> Result<&Instance<ComponentPorts>> {
        anyhow::ensure!(self.owner.owns(declared), "foreign application handle");
        self.roots
            .get(declared.id())
            .ok_or_else(|| anyhow::anyhow!("excluded root {}", declared.id()))
    }
}
