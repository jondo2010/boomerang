//! Project typed handles from the same interface used by the compiler.
//!
//! Use `ApplicationBuilder::component` to add each root and obtain its typed port handles.
//! Pass those handles to `ApplicationBuilder::connect` before calling `ApplicationBuilder::finish`.
//! The resulting [`ConfiguredTopology`] supports placement and target compilation.
//!
//! For runtime compilation, enable `hosted` and attach inputs before the graph moves into compilation.
//! For a generated application, use [`ApplicationBuilder::with_bounds`](crate::ApplicationBuilder::with_bounds) to collect metadata without hosted factories.

mod projection;
#[doc(hidden)]
pub use projection::*;
/// Select a host callback without imposing projection bounds on manual resources.
pub(crate) fn wiring<R: crate::Reactor>() -> Option<Wiring> {
    <R::Interface as crate::Resource>::wiring::<R>()
}
pub(crate) mod connections;
pub use connections::{broadcast, connect, Connection, FlattenPorts, ParentInput, ParentOutput};

use crate::{builder::compiler::*, Bank, Input, Output};

/// Connection handles for a configured declaration.
pub type ComponentHandle<I> = Instance<
    <<<I as crate::Describe>::Declaration as crate::Reactor>::Interface as InterfacePorts>::Ports,
>;

/// A declared public interface and its typed connection handles.
pub trait InterfacePorts {
    /// Handle bundle with one field per public port.
    type Ports;
    /// Check payload types against the configured graph.
    fn ports(ports: &ComponentPorts) -> Result<Self::Ports, DeclarationError>;
}
impl PortField for () {
    type Handle = ();
    fn bind(_: &ComponentPorts, _: &str) -> Result<(), DeclarationError> {
        Ok(())
    }
    fn declare(
        _: &str,
        _: &mut Vec<ReactorField>,
        _: SchemaLookup,
    ) -> Result<(), DeclarationError> {
        Ok(())
    }
}

/// Builder-owned storage for port metadata from portable interface declarations.
#[doc(hidden)]
pub type InterfaceFields = Vec<ReactorField>;

/// Payload lookup for statically sized interfaces.
#[doc(hidden)]
pub type SchemaLookup = fn(std::any::TypeId) -> Option<&'static str>;

impl InterfacePorts for () {
    type Ports = ();
    fn ports(_: &ComponentPorts) -> Result<(), DeclarationError> {
        Ok(())
    }
}

/// Project a port, a nested interface or an indexed collection without inspecting Rust type names.
pub trait PortField {
    /// Typed handle or handle collection that represents this public field.
    type Handle;
    /// Describe the field without evaluating a component configuration.
    #[doc(hidden)]
    fn declare(
        name: &str,
        _: &mut Vec<ReactorField>,
        _: SchemaLookup,
    ) -> Result<(), DeclarationError> {
        Err(DeclarationError::Port(format!(
            "{name} requires a static port shape"
        )))
    }
    /// Resolve `name` against the compiled port directory and check the expected field type.
    fn bind(ports: &ComponentPorts, name: &str) -> Result<Self::Handle, DeclarationError>;

    /// Resolve a nested field relative to the enclosing interface path.
    #[doc(hidden)]
    fn bind_field(
        ports: &ComponentPorts,
        prefix: &str,
        field: &str,
    ) -> Result<Self::Handle, DeclarationError> {
        if prefix.is_empty() {
            Self::bind(ports, field)
        } else {
            Self::bind(ports, &format!("{prefix}.{field}"))
        }
    }
}
impl<T: 'static> PortField for Input<T> {
    type Handle = TopologyInput<T>;
    fn declare(
        name: &str,
        fields: &mut Vec<ReactorField>,
        lookup: SchemaLookup,
    ) -> Result<(), DeclarationError> {
        let local = std::any::TypeId::of::<T>();
        let key = lookup(local).ok_or_else(|| DeclarationError::Port(name.into()))?;
        fields.push(ReactorField::Input(
            name.into(),
            PayloadSchema { local, key },
        ));
        Ok(())
    }
    fn bind(ports: &ComponentPorts, name: &str) -> Result<Self::Handle, DeclarationError> {
        ports.input(name)
    }
}
impl<T: 'static> PortField for Output<T> {
    type Handle = TopologyOutput<T>;
    fn declare(
        name: &str,
        fields: &mut Vec<ReactorField>,
        lookup: SchemaLookup,
    ) -> Result<(), DeclarationError> {
        let local = std::any::TypeId::of::<T>();
        let key = lookup(local).ok_or_else(|| DeclarationError::Port(name.into()))?;
        fields.push(ReactorField::Output(
            name.into(),
            PayloadSchema { local, key },
        ));
        Ok(())
    }
    fn bind(ports: &ComponentPorts, name: &str) -> Result<Self::Handle, DeclarationError> {
        ports.output(name)
    }
}
impl<T: PortField> PortField for Bank<T> {
    type Handle = Vec<T::Handle>;
    fn bind(ports: &ComponentPorts, name: &str) -> Result<Self::Handle, DeclarationError> {
        (0..ports.width(name))
            .map(|i| T::bind(ports, &format!("{name}[{i}]")))
            .collect()
    }
}
impl<T: PortField, const N: usize> PortField for [T; N] {
    type Handle = [T::Handle; N];
    fn declare(
        name: &str,
        fields: &mut Vec<ReactorField>,
        lookup: SchemaLookup,
    ) -> Result<(), DeclarationError> {
        for i in 0..N {
            T::declare(&format!("{name}[{i}]"), fields, lookup)?;
        }
        Ok(())
    }
    fn bind(ports: &ComponentPorts, name: &str) -> Result<Self::Handle, DeclarationError> {
        Bank::<T>::bind(ports, name)?
            .try_into()
            .map_err(|_| DeclarationError::Port(name.into()))
    }
}

use crate::builder::authoring::{AuthoredApplication, RootConfig, TargetBinding};
use crate::{builder::DescriptorBounds, Describe, Reactor};
use anyhow::{Context, Result};
use std::collections::BTreeMap;

/// Assemble typed components before choosing a deployment or execution policy.
pub struct Immediate {
    /// Accumulates instance declarations and connections before validation.
    pub(crate) topology: TopologyDraft,
    /// Target initializer metadata by instance identity.
    pub(crate) bindings: BTreeMap<ComponentInstanceId, TargetBinding>,
    /// Provides public ports by full instance path.
    pub(crate) instances_by_path: BTreeMap<String, Instance<ComponentPorts>>,
    /// Collects hosted factories and input endpoints.
    #[cfg(feature = "hosted")]
    pub(crate) live: crate::hosted::LiveBindings,
    /// Optional storage limits for reactor declarations.
    bounds: Option<DescriptorBounds>,
}

/// Internal shorthand for the builder that installs components immediately.
pub(crate) type TopologyBuilder = crate::ApplicationBuilder<Immediate>;

impl crate::ApplicationBuilder<Immediate> {
    /// Start a topology. Without hosted execution, reactor storage bounds remain unspecified.
    /// Build scripts can declare target storage bounds with [Self::with_bounds].
    pub fn immediate(name: &str) -> Result<Self> {
        Ok(Self {
            mode: Immediate {
                topology: TopologyDraft::new(name)?,
                bindings: BTreeMap::new(),
                instances_by_path: BTreeMap::new(),
                #[cfg(feature = "hosted")]
                live: Default::default(),
                bounds: None,
            },
        })
    }

    /// Collect target metadata without constructing or retaining live state factories.
    pub fn with_bounds(name: &str, bounds: DescriptorBounds) -> Result<Self> {
        let mut app = Self::immediate(name)?;
        app.mode.bounds = Some(bounds);
        Ok(app)
    }

    /// Declare one component and its configured children.
    pub fn component<I: Component>(
        &mut self,
        name: &str,
        config: I::Config,
    ) -> Result<Instance<I::Ports>> {
        anyhow::ensure!(
            !name.contains('/'),
            "declare nested instances with Child::new"
        );
        I::install(self, name, config)
    }

    /// Collect one component tree with explicit target bounds.
    /// This operation retains metadata only, even when hosted execution is available.
    pub fn component_with_bounds<I: Describe>(
        &mut self,
        name: &str,
        config: <I::Declaration as Reactor>::Config,
        bounds: DescriptorBounds,
    ) -> Result<ComponentHandle<I>>
    where
        <I::Declaration as Reactor>::Interface: InterfacePorts,
        <I::Declaration as Reactor>::Config: 'static,
    {
        anyhow::ensure!(
            !name.contains('/'),
            "declare nested instances with Child::new"
        );
        crate::metadata::install_metadata::<I>(self, name, &config, bounds, Identity::Declaration)
    }

    /// Recreate a nonliteral root configuration from the same function on both platforms.
    pub fn component_with<I: Component>(
        &mut self,
        name: &str,
        factory: ConfigFactory<I::Config>,
    ) -> Result<Instance<I::Ports>> {
        let instance = self.component::<I>(name, (factory.make)())?;
        if let Some(binding) = self.mode.bindings.get_mut(instance.id()) {
            binding.config = RootConfig::Factory(factory.path);
        }
        Ok(instance)
    }

    /// Registers the component tree and indexes its public ports by path.
    pub(crate) fn install_tree<'a, I: Describe>(
        &mut self,
        root: &str,
        components: impl IntoIterator<Item = (&'a str, &'a ConfiguredComponent, Option<Wiring>)>,
    ) -> Result<ComponentHandle<I>>
    where
        <I::Declaration as Reactor>::Interface: InterfacePorts,
    {
        let components: Vec<_> = components.into_iter().collect();
        let (selected, instances) = self.mode.topology.component_tree_with_links(
            root,
            components.iter().map(|&(path, c, _)| (path, c)),
            <I::Declaration as Reactor>::Interface::ports,
            |tree| {
                let mut links = Vec::new();
                for &(path, _, wire) in &components {
                    let Some(wire) = wire else { continue };
                    links.extend(
                        wire(tree, path)
                            .map_err(|e| TopologyAuthoringError::Wiring(format!("{path}: {e}")))?,
                    );
                }
                Ok(links)
            },
        )?;
        self.mode.instances_by_path.extend(instances);
        Ok(selected)
    }

    /// Install a compiler declaration directly and return its typed ports.
    #[doc(hidden)]
    pub fn declare<D: ComponentDefinition>(
        &mut self,
        name: &str,
        definition: D,
    ) -> DeclarationResult<D::Ports> {
        Ok(self.mode.topology.instance(name, definition)?)
    }

    /// Get the public ports of an assembled instance by its slash-separated path.
    pub fn ports(&self, path: &str) -> Result<&ComponentPorts> {
        self.mode
            .instances_by_path
            .get(path)
            .map(|i| &i.ports)
            .with_context(|| format!("unknown instance {path}"))
    }

    /// Install a batch of typed declarations atomically.
    pub fn connections(&mut self, items: impl IntoIterator<Item = Connection>) -> Result<()> {
        Ok(self
            .mode
            .topology
            .connect_batch(connections::expand(items)?)?)
    }

    /// Connect two ports at the same logical tag.
    pub fn connect<T>(
        &mut self,
        output: &TopologyOutput<T>,
        input: &TopologyInput<T>,
    ) -> Result<()> {
        Ok(self.mode.topology.connect(output, input)?)
    }
    /// Connect typed ports after a logical delay. Zero keeps both ports at the same tag.
    /// The delay must fit in u64 nanoseconds. Local and routed edges apply it once.
    pub fn connect_after<T>(
        &mut self,
        output: &TopologyOutput<T>,
        input: &TopologyInput<T>,
        delay: std::time::Duration,
    ) -> Result<()> {
        Ok(self.mode.topology.connect_after(output, input, delay)?)
    }

    /// Preserve explicit physical or logical timing from a deployment contract.
    pub fn connect_with_semantics<T>(
        &mut self,
        output: &TopologyOutput<T>,
        input: &TopologyInput<T>,
        semantics: ConnectionSemantics,
    ) -> Result<()> {
        Ok(self
            .mode
            .topology
            .connect_with_semantics(output, input, semantics)?)
    }

    /// Forward a parent input to a direct child's input.
    pub fn forward_input<T>(
        &mut self,
        parent: &TopologyInput<T>,
        child: &TopologyInput<T>,
    ) -> Result<()> {
        Ok(self.mode.topology.forward_input(parent, child)?)
    }

    /// Forward a direct child's output to a parent output.
    pub fn forward_output<T>(
        &mut self,
        child: &TopologyOutput<T>,
        parent: &TopologyOutput<T>,
    ) -> Result<()> {
        Ok(self.mode.topology.forward_output(child, parent)?)
    }

    /// Validate and freeze all declarations.
    pub fn finish(self) -> Result<ConfiguredTopology> {
        let (graph, catalog, selections) = self.mode.topology.finish_configured()?;
        Ok(ConfiguredTopology {
            bindings: self.mode.bindings,
            graph,
            catalog,
            selections,
            #[cfg(feature = "hosted")]
            inputs: self.mode.live.inputs,
            #[cfg(feature = "hosted")]
            exports: self.mode.live.exports,
        })
    }
}

/// Result of installing a component with a known port bundle.
#[doc(hidden)]
pub type DeclarationResult<P> = Result<Instance<P>>;

/// A component declaration accepted by the topology builder.
pub trait Component {
    /// Configuration consumed during declaration.
    type Config;
    /// Typed connection handles.
    type Ports;
    /// Add this configured component to the builder under the supplied name.
    #[doc(hidden)]
    fn install(
        app: &mut TopologyBuilder,
        name: &str,
        config: Self::Config,
    ) -> Result<Instance<Self::Ports>>;
}

impl<I: Describe> Component for I
where
    <I::Declaration as Reactor>::Interface: InterfacePorts,
    <I::Declaration as Reactor>::Config: 'static,
{
    type Config = <I::Declaration as Reactor>::Config;
    type Ports = <<I::Declaration as Reactor>::Interface as InterfacePorts>::Ports;
    fn install(
        app: &mut TopologyBuilder,
        name: &str,
        config: Self::Config,
    ) -> Result<Instance<Self::Ports>> {
        install::<I>(app, name, config, Identity::Declaration)
    }
}

/// Choose the contract used for a complete component tree.
#[derive(Clone, Copy)]
pub(crate) enum Identity {
    /// Immediate construction uses the reactor declaration.
    Declaration,
    /// Selectable implementations share their public interface.
    Interface,
}
impl Identity {
    /// Resolve identity independently of the execution backend.
    pub(crate) fn contract<I: Describe>(self) -> (&'static str, u64) {
        match self {
            Self::Declaration => (I::declaration_name(), 1),
            Self::Interface => {
                crate::deployment::identity::<<I::Declaration as Reactor>::Interface>()
            }
        }
    }
}

/// Install the selected component using the destination builder's backend.
pub(crate) fn install<I: Describe>(
    app: &mut TopologyBuilder,
    name: &str,
    config: <I::Declaration as Reactor>::Config,
    identity: Identity,
) -> Result<ComponentHandle<I>>
where
    <I::Declaration as Reactor>::Interface: InterfacePorts,
    <I::Declaration as Reactor>::Config: 'static,
{
    if let Some(bounds) = app.mode.bounds {
        return crate::metadata::install_metadata::<I>(app, name, &config, bounds, identity);
    }
    #[cfg(feature = "hosted")]
    {
        app.install_live::<I>(name, config, identity)
    }
    #[cfg(not(feature = "hosted"))]
    {
        crate::metadata::install_metadata::<I>(
            app,
            name,
            &config,
            DescriptorBounds::default(),
            identity,
        )
    }
}

/// A validated logical topology with optional host factories.
pub struct ConfiguredTopology {
    /// Target initializer metadata by instance identity.
    bindings: BTreeMap<ComponentInstanceId, TargetBinding>,
    /// Validated instances and connections for placement.
    pub(crate) graph: ApplicationTopology,
    /// Available implementations for deployment resolution.
    pub(crate) catalog: ImplementationCatalog,
    /// Implementation choices for individual instances.
    pub(crate) selections: Vec<ImplementationBinding>,
    /// Input endpoints and observation hooks for hosted execution.
    #[cfg(feature = "hosted")]
    pub(crate) inputs: crate::hosted::Inputs<crate::hosted::HostedValue>,
    /// Deferred hosted factories by instance path.
    #[cfg(feature = "hosted")]
    pub(crate) exports: BTreeMap<String, crate::hosted::Export>,
}

impl ConfiguredTopology {
    /// Borrow the stable graph for placement.
    pub fn topology(&self) -> &ApplicationTopology {
        &self.graph
    }

    /// Pass the frozen topology to the deployment compiler.
    pub fn into_topology(self) -> ApplicationTopology {
        self.graph
    }

    /// Compile a local program without consuming the graph or running a factory.
    pub fn compile_for(&self, target: &str) -> Result<LocalProgram> {
        self.compile_local(TargetTriple::new(target)?, &Default::default())
    }

    /// Resolves local placement and compiles the selected target program.
    pub(crate) fn compile_local(
        &self,
        target: TargetTriple,
        options: &local::PortableOptions,
    ) -> Result<LocalProgram> {
        let resolved = DeploymentResolution::local_borrowed(
            &self.graph,
            &self.catalog,
            &self.selections,
            target,
        )?;
        Ok(LocalProgram::compile(resolved, options)?)
    }
}

impl From<ConfiguredTopology> for AuthoredApplication {
    fn from(graph: ConfiguredTopology) -> Self {
        Self {
            topology: graph.graph,
            catalog: graph.catalog,
            selections: graph.selections,
            bindings: graph.bindings,
        }
    }
}

/// A shared deterministic configuration function and its path in the target crate.
pub struct ConfigFactory<C> {
    /// Constructs the configuration on the build host.
    pub(crate) make: fn() -> C,
    /// Names the same function in generated target code.
    pub(crate) path: &'static str,
}

impl<C> ConfigFactory<C> {
    /// Pair a configuration factory with the path that generated code calls on the target.
    #[doc(hidden)]
    pub fn new(make: fn() -> C, path: &'static str) -> Self {
        Self { make, path }
    }
}

/// Supply a target-visible configuration function, for example `config_factory!(crate::settings::gain)`.
#[macro_export]
macro_rules! config_factory {
    ($path:path) => {
        $crate::topology::ConfigFactory::new($path, ::core::stringify!($path))
    };
}
