//! Registers hosted factories and binds physical inputs.
//!
//! Compilation consumes the configured graph and retains its factories for the first execution.
//! Use [`CompiledApplication::into_parts`] to keep a reusable schedule.
//! A later run checks the new graph and implementation choices before the first factory runs.

use super::{Export, Initialize, Run, StorageLimits};
use crate::builder::{DescriptorBound::Known, DescriptorBounds};
use crate::topology::{ComponentHandle, InterfacePorts};
use crate::{builder::compiler::*, Reactor};
use crate::{ConfiguredTopology, PhysicalSender};
use anyhow::{ensure, Context, Result};
pub use boomerang_runtime::execution::setup::Pacing;
use boomerang_runtime::sched::machine::Terminal;
use std::any::{Any, TypeId};
use std::{collections::BTreeMap, time::Duration};

/// Execution policy is independent of topology and factory configuration.
#[derive(Clone, Copy, Debug)]
pub struct RunOptions {
    /// Native runs wait for monotonic release. Logical runs fast-forward.
    pub pacing: Pacing,
    /// Inclusive application horizon relative to startup.
    pub timeout: Option<Duration>,
    /// Upper bound on simultaneous callbacks, including the single-worker case.
    pub workers: Option<std::num::NonZeroUsize>,
    /// Optional hard ceilings for variable resources.
    pub storage: StorageLimits,
}
impl Default for RunOptions {
    fn default() -> Self {
        Self {
            pacing: Pacing::Native,
            timeout: None,
            workers: None,
            storage: StorageLimits::default(),
        }
    }
}

/// Initial descriptor sizes. RunOptions::storage sets hard ceilings.
#[derive(Clone, Copy, Debug)]
struct SizingHints {
    /// Initial queued events.
    pub queue_capacity: u64,
    /// Initial payload storage in bytes.
    pub payload_bytes: u64,
    /// Initial scratch storage in bytes.
    pub scratch_bytes: u64,
}

/// Holds one configured instance until validation of the full tree.
struct Prepared {
    /// Reactor declaration for topology assembly.
    component: ConfiguredComponent,
    /// Bind the declaration after all instances exist.
    wire: Option<crate::topology::Wiring>,
    /// Callable methods and deferred state factory.
    export: Export,
    /// Configurations that expansion transfers to child instances.
    configs: crate::plan::ChildConfigs,
}

/// Sender ordinals reserved until the complete component tree passes validation.
struct PendingInputs<'a> {
    /// Use interface identities consistently throughout a deferred component tree.
    identity: crate::topology::Identity,
    /// Previously installed endpoints and the run inbox.
    installed: &'a super::Inputs<super::HostedValue>,
    /// New endpoints in producer order.
    paths: Vec<(String, String)>,
}

/// Resolves initializer parameters against the current instance.
#[doc(hidden)]
pub struct SenderBindings<'a> {
    /// Stable instance identity in the compiled graph.
    instance: &'a str,
    /// Configured local resources.
    fields: &'a [crate::plan::Field],
    /// Inbox shared with external input producers.
    installed: &'a super::Inputs<super::HostedValue>,
    /// Provisional producer destinations.
    paths: &'a mut Vec<(String, String)>,
}

impl SenderBindings<'_> {
    /// Reserve an input without starting its producer.
    pub fn sender<T: Send + Sync + 'static>(
        &mut self,
        path: &str,
    ) -> Result<PhysicalSender<T>, crate::Error> {
        if !self.fields.iter().any(|f| {
            f.child.is_none()
                && f.path == path
                && matches!(f.kind, crate::Kind::Physical(_))
                && f.payload == TypeId::of::<T>()
        }) {
            return Err("unknown local physical action or incorrect sender payload type");
        }
        let index = self.installed.paths.len() + self.paths.len();
        let instance =
            ReactorDeclaration::instance_id(self.instance).map_err(|_| "invalid instance path")?;
        self.paths.push((instance.to_string(), path.into()));
        Ok(PhysicalSender::live(self.installed.inbox.sender(index)))
    }
}

/// Configuration consumed by a hosted implementation's initializer.
type InitConfig<I> = <<I as crate::Describe>::Declaration as Reactor>::Config;

/// Initialization uses the reactor error contract for binding and construction.
type InitResult<T> = Result<T, crate::Error>;

/// Bind live capabilities before deferring the constructor until execution.
#[doc(hidden)]
pub trait HostedInitialize: crate::ReactorImplementation {
    /// Validate additional requirements from handwritten implementations.
    fn check(_: &str, _: &<Self::Declaration as Reactor>::Config) -> Result<()> {
        Ok(())
    }
    /// Capture typed senders without constructing state.
    fn bind(
        inputs: &mut SenderBindings<'_>,
    ) -> InitResult<
        impl FnOnce(InitConfig<Self>, Option<crate::ExecutionClock>) -> InitResult<Self> + 'static,
    >;
}
impl<I: Initialize> HostedInitialize for I {
    fn check(name: &str, config: &<I::Declaration as Reactor>::Config) -> Result<()> {
        super::check_requirements::<I>(name, config)
    }
    fn bind(
        _: &mut SenderBindings<'_>,
    ) -> InitResult<
        impl FnOnce(InitConfig<I>, Option<crate::ExecutionClock>) -> InitResult<I> + 'static,
    > {
        Ok(|config, _| I::initialize(config))
    }
}

/// Checks initializer requirements and derives a bounded component from the configured plan.
fn prepare<I: HostedInitialize + Send>(
    inputs: &mut PendingInputs<'_>,
    path: &str,
    name: &str,
    hints: SizingHints,
    config: <I::Declaration as Reactor>::Config,
) -> Result<Prepared>
where
    <I::Declaration as Reactor>::Config: 'static,
{
    I::check(name, &config)?;
    let bounds = DescriptorBounds {
        state_bytes: Known(core::mem::size_of::<I>() as u64),
        queue_capacity: Known(hints.queue_capacity),
        payload_bytes: Known(hints.payload_bytes),
        scratch_bytes: Known(hints.scratch_bytes),
    };
    let (plan, configs) = crate::plan::configured_plan::<I>(name, &config)?;
    let factory = I::bind(&mut SenderBindings {
        instance: path,
        fields: &plan.fields,
        installed: inputs.installed,
        paths: &mut inputs.paths,
    })
    .map_err(anyhow::Error::msg)
    .with_context(|| format!("cannot bind initializer at {path}"))?;
    let (component, export) = Export::from_plan::<I>(
        inputs.identity.contract::<I>(),
        name,
        config,
        bounds,
        factory,
        I::REQUIRES_CLOCK,
        plan,
    )?;
    Ok(Prepared {
        wire: crate::topology::wiring::<I::Declaration>(),
        component,
        export,
        configs,
    })
}

/// Erased factory for one configured instance.
type Prepare =
    fn(&mut PendingInputs<'_>, &str, &str, SizingHints, Box<dyn Any>) -> Result<Prepared>;

/// Factory information for a component implementation before the builder configures it.
#[doc(hidden)]
#[derive(Clone)]
pub struct Registration {
    /// Implementation name used for registration and diagnostics.
    name: String,
    /// Check the erased configuration and prepare the deferred factory.
    prepare: Prepare,
}

impl Registration {
    /// Register the factory for a concrete implementation and its configuration type.
    pub fn of<I: HostedInitialize + Send>(name: &str) -> Self
    where
        <I::Declaration as Reactor>::Config: 'static,
    {
        Registration {
            name: name.into(),
            prepare: |inputs, path, name, hints, config| {
                let config = config
                    .downcast::<<I::Declaration as Reactor>::Config>()
                    .map_err(|_| anyhow::anyhow!("incompatible configuration for {name}"))?;
                prepare::<I>(inputs, path, name, hints, *config)
            },
        }
    }
}

impl Default for SizingHints {
    fn default() -> Self {
        Self {
            queue_capacity: 4,
            payload_bytes: 64,
            scratch_bytes: 64,
        }
    }
}

/// Collects native execution resources during topology assembly.
#[derive(Default)]
pub(crate) struct LiveBindings {
    /// Physical input endpoints and execution observer.
    pub(crate) inputs: super::Inputs<super::HostedValue>,
    /// Deferred factories by component instance identity.
    pub(crate) exports: BTreeMap<String, Export>,
    /// Explicit factory choices by concrete implementation type.
    registrations: BTreeMap<TypeId, Registration>,
}

impl crate::TopologyBuilder {
    /// Supply this graph's stop handle to a component initializer through its configuration.
    /// A worker can request graceful shutdown without a physical input.
    /// Drop all handles to permit automatic idle termination.
    pub fn stop_handle(&mut self) -> boomerang_hosted::StopHandle {
        self.mode.live.inputs.inbox.stop_handle()
    }

    /// Check whether a concrete implementation already has a factory name.
    #[cfg(feature = "replay")]
    pub(crate) fn is_registered<I: 'static>(&self) -> bool {
        self.mode
            .live
            .registrations
            .contains_key(&TypeId::of::<I>())
    }

    /// Register a child implementation once, independent of instance paths and configuration.
    pub fn register<I: HostedInitialize + Send>(&mut self, name: &str) -> Result<()>
    where
        <I::Declaration as Reactor>::Config: 'static,
    {
        ImplementationId::new(name)?;
        let key = TypeId::of::<I>();
        ensure!(
            !self.mode.live.registrations.contains_key(&key)
                && !self
                    .mode
                    .live
                    .registrations
                    .values()
                    .any(|r| r.name == name),
            "duplicate registration for {name}"
        );
        self.mode
            .live
            .registrations
            .insert(key, Registration::of::<I>(name));
        Ok(())
    }

    /// Checks the complete instance tree before it installs factories and ports.
    pub(crate) fn install_live<I: crate::Describe>(
        &mut self,
        path: &str,
        config: <I::Declaration as Reactor>::Config,
        identity: crate::topology::Identity,
    ) -> Result<ComponentHandle<I>>
    where
        <I::Declaration as Reactor>::Config: 'static,
        <I::Declaration as Reactor>::Interface: InterfacePorts,
    {
        let registration = self
            .mode
            .live
            .registrations
            .get(&TypeId::of::<I>())
            .cloned()
            .or_else(I::registration)
            .with_context(|| format!("no component initializer registered for {path}"))?;
        let mut inputs = PendingInputs {
            identity,
            installed: &self.mode.live.inputs,
            paths: Vec::new(),
        };
        let prepared = (registration.prepare)(
            &mut inputs,
            path,
            &registration.name,
            SizingHints::default(),
            Box::new(config),
        )?;
        // Resolve the complete tree before publishing any instance handles.
        let mut pending = BTreeMap::new();
        self.expand(&mut inputs, path, prepared, &mut Vec::new(), &mut pending)?;
        let mut identities = BTreeMap::new();
        for export in self
            .mode
            .live
            .exports
            .values()
            .chain(pending.values().map(|p| &p.export))
        {
            let id = &export.identity.0.implementation;
            if let Some(previous) = identities.insert(id, export.implementation) {
                ensure!(
                    previous == export.implementation,
                    "incompatible implementation identity {id}"
                );
            }
        }
        let paths = inputs.paths;
        let selected = self.install_tree::<I>(
            path,
            pending
                .iter()
                .map(|(path, p)| (path.as_str(), &p.component, p.wire)),
        )?;
        self.mode.live.inputs.paths.extend(paths);
        self.mode
            .live
            .exports
            .extend(pending.into_iter().map(|(path, p)| {
                (
                    self.mode.instances_by_path[&path].id().to_string(),
                    p.export,
                )
            }));
        Ok(selected)
    }

    /// Resolves descendant factories and rejects recursive implementations.
    fn expand(
        &self,
        inputs: &mut PendingInputs<'_>,
        path: &str,
        mut prepared: Prepared,
        ancestors: &mut Vec<TypeId>,
        pending: &mut BTreeMap<String, Prepared>,
    ) -> Result<()> {
        let export = &prepared.export;
        ensure!(
            !ancestors.contains(&export.implementation),
            "recursive child reactor at {path}"
        );
        ensure!(
            !self.mode.live.exports.contains_key(path),
            "duplicate instance {path}"
        );
        ancestors.push(export.implementation);
        for child in &export.children {
            let child_path = format!("{path}/{}", child.path);
            let crate::plan::ChildConfig {
                config,
                registration: default,
                ..
            } = prepared
                .configs
                .remove(&child.path)
                .with_context(|| format!("missing configuration at {child_path}"))?;
            let selected = self
                .mode
                .live
                .registrations
                .get(&child.implementation)
                .or_else(|| {
                    default.as_ref().filter(|candidate| {
                        !self
                            .mode
                            .live
                            .registrations
                            .values()
                            .any(|registration| registration.name == candidate.name)
                    })
                })
                .with_context(|| format!("unregistered child implementation at {child_path}"))?;
            let child = (selected.prepare)(
                inputs,
                &child_path,
                &selected.name,
                SizingHints::default(),
                config,
            )
            .with_context(|| format!("cannot configure {child_path}"))?;
            self.expand(inputs, &child_path, child, ancestors, pending)?;
        }
        ancestors.pop();
        ensure!(
            pending.insert(path.to_owned(), prepared).is_none(),
            "duplicate child {path}"
        );
        Ok(())
    }
}

impl ConfiguredTopology {
    /// Attach a fresh scheduler source from the hosted telemetry exporter.
    pub fn observe(&mut self, handle: boomerang_runtime_types::observation::ObservationHandle) {
        self.inputs.observer = Some(handle);
    }
    /// Bind an ordinary physical action before starting native execution.
    /// Drop all sender clones to allow automatic idle termination.
    pub fn physical_input<T: Send + Sync + 'static>(
        &mut self,
        instance: &str,
        path: &str,
    ) -> Result<PhysicalSender<T>> {
        let index = self.bind_input::<T>(instance, path)?;
        Ok(PhysicalSender::live(self.inputs.inbox.sender(index)))
    }

    /// Bind one required pre-start sample. The initializer must use a capacity-one
    /// channel and a nonblocking send. The owner admits the sample after all
    /// initializers succeed, before dispatching the first reaction.
    pub fn initial_input<T: Send + Sync + 'static>(
        &mut self,
        instance: &str,
        path: &str,
        initial: std::sync::mpsc::Receiver<T>,
    ) -> Result<()> {
        let index = self.bind_input::<T>(instance, path)?;
        self.inputs.inbox.initial(index, move || {
            initial
                .try_recv()
                .ok()
                .map(|value| super::HostedValue(Box::new(value)))
        });
        Ok(())
    }

    /// Checks the physical payload type and assigns a producer ordinal.
    fn bind_input<T: 'static>(&mut self, instance: &str, path: &str) -> Result<usize> {
        let e = self.exports.get(instance).context("unknown instance")?;
        ensure!(e.identity.0.fields.iter().any(|f| matches!(f,ReactorField::Physical(name,_,_,schema) if name==path && schema.local==TypeId::of::<T>())), "unknown physical action or incorrect payload type");
        let index = self.inputs.paths.len();
        self.inputs.paths.push((instance.into(), path.into()));
        Ok(index)
    }

    /// Compile and run with native pacing and automatic worker selection.
    pub fn run(self) -> Result<Run> {
        self.compile()?.run(RunOptions::default())
    }

    /// Compile for an implicit host and execute after complete preflight.
    pub fn run_logical(self, timeout: Option<Duration>) -> Result<Run> {
        self.compile()?.run_logical(timeout)
    }

    /// Match factories to typed component IDs before any initializer runs.
    fn implementation_types(&self) -> Result<Vec<TypeId>> {
        ensure!(
            self.exports.len() == self.graph.components().count(),
            "runtime-compiled execution requires a factory for every component"
        );
        self.graph
            .components()
            .map(|(id, _)| {
                self.exports
                    .get(&id.to_string())
                    .map(|export| export.implementation)
                    .with_context(|| format!("missing factory for {id}"))
            })
            .collect()
    }

    /// Prepare fresh factories for a previously compiled schedule.
    pub fn into_configuration(self) -> Result<RunConfiguration> {
        let types = self.implementation_types()?;
        Ok(RunConfiguration {
            source: ConfigurationSource::Fresh(Box::new(ScheduleRequirements {
                topology: self.graph,
                selections: self.selections,
                types,
            })),
            exports: self.exports,
            inputs: self.inputs,
        })
    }

    /// Consume the graph and prepare its first execution. Factories stay dormant.
    pub fn compile(self) -> Result<CompiledApplication> {
        self.compile_observed(
            #[cfg(feature = "replay")]
            None,
            #[cfg(feature = "replay")]
            None,
            #[cfg(feature = "replay")]
            None,
        )
    }

    /// Resolve recording selectors against the keys allocated by this compilation.
    pub(crate) fn compile_observed(
        self,
        #[cfg(feature = "replay")] recording: Option<boomerang_replay::Resolved>,
        #[cfg(feature = "replay")] mut validation: Option<crate::deployment::validation::Setup<'_>>,
        #[cfg(feature = "replay")] counts: Option<BTreeMap<PortId, u64>>,
    ) -> Result<CompiledApplication> {
        let types = self.implementation_types()?;
        let target = TargetTriple::new(format!(
            "{}-unknown-{}",
            std::env::consts::ARCH,
            std::env::consts::OS
        ))?;
        let resolved = DeploymentResolution::local_borrowed(
            &self.graph,
            &self.catalog,
            &self.selections,
            target,
        )?;
        #[cfg(feature = "replay")]
        let mut ports = BTreeMap::new();
        #[cfg(feature = "replay")]
        let mappings =
            (recording.is_some() || validation.is_some() || counts.is_some()).then_some(&mut ports);
        #[cfg(feature = "replay")]
        let providers = validation.as_mut().map(|setup| &mut setup.providers);
        #[cfg(not(feature = "replay"))]
        let mappings = None;
        #[cfg(not(feature = "replay"))]
        let providers = None;
        let program = LocalProgram::compile_with_providers(
            resolved,
            &local::PortableOptions {
                infer_parallel_lanes: true,
                ..Default::default()
            },
            mappings,
            providers,
        );
        #[cfg(feature = "replay")]
        let program = program.map_err(|error| {
            if let (CompileError::ReactionCycle { dependencies, .. }, Some(providers)) =
                (&error, validation.as_ref().map(|setup| &setup.providers))
            {
                let paths = dependencies
                    .iter()
                    .filter_map(|edge| {
                        let PrecedenceCause::Port(port) = &edge.cause else {
                            return None;
                        };
                        let source = providers.sources.iter().find(|source| {
                            source.reaction == edge.after && source.prerequisites.contains(port)
                        })?;
                        Some(format!("{port} -> {}", source.delivery))
                    })
                    .collect::<std::collections::BTreeSet<_>>();
                if !paths.is_empty() {
                    return anyhow::Error::new(error).context(format!(
                        "immediate feedback cycle through {}",
                        paths.into_iter().collect::<Vec<_>>().join(", ")
                    ));
                }
            }
            anyhow::Error::new(error)
        });
        let program = program?;
        let inputs = self.inputs;
        #[cfg(feature = "replay")]
        let inputs = {
            let mut inputs = inputs;
            #[cfg(feature = "persistence")]
            if !inputs.groups.is_empty() {
                use boomerang_runtime_types::image::{ModeIndex, PortIndex};
                let (image, _) = program.parts();
                let ids = LocalProgram::mode_ids(&self.graph);
                ensure!(
                    ids.len() == image.modes().len(),
                    "mode mapping does not match schedule"
                );
                for (offset, group) in std::mem::take(&mut inputs.groups).into_iter().enumerate() {
                    let (owner, _, _) = image
                        .reactor_declarations()
                        .find(|(owner, decl, _)| {
                            decl.fields.iter().any(|field| {
                                let ReactorField::Modes(name, _) = field else {
                                    return false;
                                };
                                ReactorDeclaration::port_id(&owner.to_string(), name)
                                    .is_ok_and(|id| id == group)
                            })
                        })
                        .with_context(|| format!("missing mode group {group}"))?;
                    let slot = PortIndex::new((image.ports().len() + offset).try_into()?);
                    ensure!(
                        ports.insert(group.clone(), slot).is_none(),
                        "ambiguous mode group {group}"
                    );
                    for (i, id) in ids.iter().enumerate() {
                        if id
                            .path()
                            .segments()
                            .split_last()
                            .is_some_and(|(_, parent)| parent == owner.path().segments())
                        {
                            let name = id.to_string().rsplit('/').next().unwrap().to_owned();
                            inputs
                                .modes
                                .insert(ModeIndex::new(i.try_into()?), (slot, name));
                        }
                    }
                }
            }
            if inputs.replay.requires_logical() {
                let (image, local) = program.parts();
                boomerang_replay::validate_schedule(
                    image.actions().as_slice(),
                    image.reactions().as_slice(),
                    local.image().reactions.as_slice(),
                )?;
            }
            if let Some(counts) = counts {
                inputs.deliveries = Some(Box::new(crate::DeliveryReport::bind(&ports, counts)?));
            }
            if let Some(validation) = validation {
                inputs.validation = Some(Box::new(validation.bind(&ports)?));
            }
            if let Some(recording) = recording {
                let recorder = recording.bind(&ports)?;
                #[cfg(feature = "persistence")]
                anyhow::ensure!(
                    !recorder.is_streaming() || inputs.validation.is_none(),
                    "online verification cannot stream recordings"
                );
                inputs.recording = Some(Box::new(recorder));
            }
            inputs
        };
        let identity = self.graph.identity();
        Ok(CompiledApplication {
            schedule: CompiledSchedule {
                program,
                requirements: ScheduleRequirements {
                    topology: self.graph,
                    selections: self.selections,
                    types,
                },
            },
            configuration: RunConfiguration {
                source: ConfigurationSource::Initial(identity),
                inputs,
                exports: self.exports,
            },
        })
    }
}

/// A native schedule and the move-only configuration for its first run.
pub struct CompiledApplication {
    /// Reusable execution data.
    schedule: CompiledSchedule,
    /// Factories and inputs from the graph that produced the schedule.
    configuration: RunConfiguration,
}

impl std::fmt::Debug for CompiledApplication {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let program = &self.schedule.program;
        f.debug_struct("CompiledApplication")
            .field("topology", self.topology())
            .field("image", program.parts().0)
            .field("delays", &program.delays())
            .finish_non_exhaustive()
    }
}

impl CompiledApplication {
    /// Set a validated external storage cutoff for indexed footage.
    #[cfg(feature = "mcap")]
    pub(crate) fn external_stop(&mut self, cutoff: crate::runtime::Tag) -> Result<()> {
        self.configuration
            .inputs
            .deliveries
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("missing playback counters"))?
            .external_stop(cutoff);
        Ok(())
    }
    /// Observe one instance through its compiled state binding.
    /// Register the supervisor before execution. Wait outside reactions.
    #[cfg(feature = "output-observation")]
    pub fn output_observer(&mut self, name: &str) -> Result<boomerang_hosted::OutputObserver> {
        let component = ReactorDeclaration::instance_id(name)?;
        let image = self.schedule.program.parts().0;
        let (owner, _) = image
            .reactors()
            .iter()
            .find(|(_, row)| {
                image
                    .required_bindings()
                    .get(row.state_binding())
                    .is_some_and(|binding| binding.component() == &component)
            })
            .ok_or_else(|| anyhow::anyhow!("unknown output reactor {name}"))?;
        Ok(self.configuration.inputs.inbox.output_observer(owner))
    }

    /// Attach a scheduler observer. Preserve any observer that the graph already supplied.
    pub fn observe(
        &mut self,
        handle: boomerang_runtime_types::observation::ObservationHandle,
    ) -> Result<()> {
        ensure!(
            self.configuration.inputs.observer.is_none(),
            "application already has a telemetry observer"
        );
        self.configuration.inputs.observer = Some(handle);
        Ok(())
    }

    /// Inspect the logical topology before execution.
    pub fn topology(&self) -> &ApplicationTopology {
        &self.schedule.requirements.topology
    }

    /// Borrow the compiled image and dispatch policy for schedule inspection.
    pub fn program(&self) -> &LocalProgram {
        &self.schedule.program
    }

    /// Retain the schedule for subsequent runs with fresh configurations.
    pub fn into_parts(self) -> (CompiledSchedule, RunConfiguration) {
        (self.schedule, self.configuration)
    }

    /// Run with logical time and the default storage limits.
    pub fn run_logical(self, timeout: Option<Duration>) -> Result<Run> {
        self.run_with_limits(timeout, StorageLimits::default())
    }

    /// Apply storage ceilings before the first initializer.
    pub fn run_with_limits(self, timeout: Option<Duration>, limits: StorageLimits) -> Result<Run> {
        self.run(RunOptions {
            pacing: Pacing::Logical,
            timeout,
            storage: limits,
            ..Default::default()
        })
    }

    /// Execute the application once with the supplied policy.
    pub fn run(self, options: RunOptions) -> Result<Run> {
        self.schedule.run(self.configuration, options)
    }
}

/// Information required to validate a fresh configuration before startup.
struct ScheduleRequirements {
    /// Logical graph before placement.
    topology: ApplicationTopology,
    /// Implementation choices in registration order.
    selections: Vec<ImplementationBinding>,
    /// Concrete reactor types in canonical component order.
    types: Vec<TypeId>,
}

/// Evidence that a configuration matches a schedule.
enum ConfigurationSource {
    /// Only the original schedule accepts its initial configuration.
    Initial(TopologyIdentity),
    /// A new graph must match all schedule requirements.
    Fresh(Box<ScheduleRequirements>),
}

/// Deferred factories and input endpoints for one execution.
pub struct RunConfiguration {
    /// Origin or structural requirements for preflight.
    source: ConfigurationSource,
    /// Factories keyed by stable instance path.
    exports: BTreeMap<String, Export>,
    /// Native input endpoints and observer.
    inputs: super::Inputs<super::HostedValue>,
}

/// A reusable native program independent of per-run factories and inputs.
pub struct CompiledSchedule {
    /// Local schedule and delays for the native target.
    program: LocalProgram,
    /// Conditions for reusing the program.
    requirements: ScheduleRequirements,
}

impl CompiledSchedule {
    /// Check compatibility before the first initializer. Consume the configuration once.
    pub fn run(&self, configuration: RunConfiguration, options: RunOptions) -> Result<Run> {
        let expected = &self.requirements;
        let identity = match configuration.source {
            ConfigurationSource::Initial(identity) => {
                ensure!(
                    identity.belongs_to(&expected.topology),
                    "configuration belongs to another schedule"
                );
                identity
            }
            ConfigurationSource::Fresh(candidate) => {
                ensure!(
                    expected.topology == candidate.topology
                        && expected.selections == candidate.selections,
                    "different application topology or bindings"
                );
                ensure!(
                    expected.types == candidate.types,
                    "different implementation type"
                );
                candidate.topology.identity()
            }
        };
        let mut run = super::execution::run_limited(
            &self.program,
            configuration.exports,
            options,
            configuration.inputs,
        )?;
        run.identity = Some(identity);
        #[cfg(feature = "replay")]
        if run.terminal == Terminal::Aborted
            && run.replay_report().is_some_and(|report| {
                matches!(
                    report.stop,
                    Some(
                        crate::ReplayStop::Verification
                            | crate::ReplayStop::Limit
                            | crate::ReplayStop::Horizon
                    )
                )
            })
        {
            return Ok(run);
        }
        ensure!(
            matches!(run.terminal, Terminal::Graceful | Terminal::Idle),
            "termination: {:?}",
            run.terminal
        );
        Ok(run)
    }
}
