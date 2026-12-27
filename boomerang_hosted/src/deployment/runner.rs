//! Native execution of a compiler-selected local deployment.
//!
//! Application wiring transfers complete generated deployment parts and a deployment clock to [`DeploymentRunner`].
//! Registration captures those constructors without creating authored state.
//! [`DeploymentRunner::run`] validates route pairing and optional compiled-Federate membership before launch.
//!
//! The runner launches one worker per selected Enclave.
//! `run()` drives coordination and native joining on its caller, normally main.
//! Workers prepare resources before any authored factory runs.
//! [`DeploymentRunner::add_prepared_deployment`] registers the complete compiled membership through the shared construction contract.
//! Explicit platform assembly can register individual Enclaves through [`DeploymentRunner::add_prepared_enclave`].
//! Workers retain those resources while they prepare native lease backing and destination access.
//! The shared coordinator releases execution only after all factories finish.
//! A control handle obtained before `run()` accepts external stop requests and exposes failure.
//! Worker execution and cleanup reside in `worker.rs`; the coordinator loop verifies native joins.

use super::clock::{DeploymentClock, HostedClock};
use super::{
    config::ExecutionOptions,
    control::{Control, CoordinatorLoop, WorkerControl, WorkerRecord},
    destinations::Destinations,
    input::{FactoryContext, WorkerInputs},
    report::{
        ExecutionHandle, ExecutionObserver, FailureCause, HostedFailure, TerminalStatus,
        WorkerPhase, WorkerReport,
    },
    setup::BindingSetup,
    worker,
};
#[cfg(feature = "parallel")]
use crate::parallel::RayonExecutor;
use crate::{HostedSignal, NativeClock, SharedGate};
#[cfg(feature = "parallel")]
use boomerang_runtime::execution::{
    deployment::{ParallelEnclaveRegistrar, PreparedParallelEnclave},
    driver::{BatchDriver, FrameBindings},
};
use boomerang_runtime::{
    error::ExecutionError,
    execution::{
        application::{ApplicationDefinition, DefinedResources, InitializationContext},
        deployment::{
            DeploymentRegistrar, EnclaveRegistrar, InitializeEnclave, PreparedDeployment,
            PreparedEnclave,
        },
        driver::{Bindings, Driver},
        ingress::{IngressBinding, IngressGate},
        setup::ExecutionProfile,
    },
    sched::{effects::EffectSummary, routes::RouteBinding},
    time::ExecutionEpoch,
};
use boomerang_runtime_types::image::{
    EnclaveId, EnclaveImageView, FederateImageView, LocalScheduleView, RuntimeBackendId, TargetId,
};
use std::{
    collections::BTreeMap,
    sync::{Arc, OnceLock},
};

/// Worker entrypoint supplied with deployment control, its signal, and the immutable startup destination registry.
type WorkerEntry =
    Box<dyn FnOnce(Arc<Control>, HostedSignal, Arc<Destinations>, super::OutputService) + Send>;

/// Admission gate selected by generated Enclave parts.
type PreparedGate<P> = <<P as PreparedEnclave>::Definition as ApplicationDefinition>::Gate;

/// Native input access for the Enclave selected by prepared parts.
type PreparedInputs<P, C> = WorkerInputs<SharedGate<PreparedGate<P>>, C>;

/// One registered Enclave's validation inputs and deferred worker construction.
struct Recipe {
    /// Optional mailbox for this worker.
    output: super::OutputService,
    #[cfg(feature = "output-observation")]
    /// Native origin for output request deadlines.
    origin: Option<std::time::Instant>,
    /// Binding identities used by the shared route-pairing validator before thread launch.
    routes: Vec<Option<RouteBinding<'static>>>,
    /// Checked local schedule whose backing identifies this selected Enclave.
    image: LocalScheduleView<'static>,
    /// Worker entry closure that retains the clock, constructors, and destination export owners.
    run: WorkerEntry,
}

/// Runs a local deployment with one native worker per compiler-selected Enclave.
///
/// Application wiring supplies complete generated parts through [`Self::add_prepared_deployment`].
/// The compiler owns topology and membership; this runner supplies native execution and lifecycle supervision.
/// Registration captures constructors without creating authored state.
/// [`Self::run`] validates the selected local routes before launching workers and coordinating startup.
/// Factories and their returned bindings remain on the assigned worker thread.
/// Each Enclave retains its own machine; the shared coordinator supplies deployment-wide lifecycle rules.
/// Individual registration methods support explicit platform assembly without replacing the aggregate application interface.
///
/// Registration selects `C` for all workers and input producers at compile time.
/// The default clock is [`NativeClock`]. Manual registration selects `ManualClockSource`.
pub struct DeploymentRunner<C: HostedClock = NativeClock> {
    /// Shared execution identity for all worker events.
    diagnostics: boomerang_runtime::diagnostics::Diagnostics,
    /// Execution epoch shared by all registered Enclaves.
    epoch: Option<ExecutionEpoch>,
    /// Exact compiled member images required by aggregate registration or `for_federate` construction.
    declared: Option<Vec<EnclaveImageView<'static>>>,
    /// Shared command endpoints, immutable diagnostics, and startup notifications.
    control: Arc<Control>,
    /// Execution lifetime for the selected clock. Native clocks need no additional state.
    clock_run: C::Run,
    /// Exclusive coordinator and native evidence owner before execution starts.
    coordinator: CoordinatorLoop,
    /// Deferred constructions keyed by the Enclave identity from each definition's schedule.
    recipes: BTreeMap<EnclaveId<'static>, Recipe>,
    /// Prepared input cells collected before launch for compiler-selected peer resolution during initialization.
    destinations: Destinations,
}

impl<C: HostedClock> DeploymentRunner<C> {
    /// Creates a runner with `options` and an initially empty worker roster.
    ///
    /// Specify `DeploymentRunner::<NativeClock>` if no registration call determines the clock type.
    /// [`Self::add_prepared_deployment`] supplies exact membership from generated parts.
    /// Use [`Self::for_federate`] when explicit per-Enclave assembly must match a compiled Federate image.
    pub fn new(options: ExecutionOptions) -> Self {
        let (control, coordinator) = Control::new(options);
        Self {
            diagnostics: crate::diagnostics(),
            epoch: None,
            declared: None,
            clock_run: Default::default(),
            control,
            coordinator,
            recipes: BTreeMap::new(),
            destinations: Destinations::default(),
        }
    }

    /// Creates a runner for the compiled Federate `image`, selected `target`, backend `runtime`, and native `options`.
    ///
    /// This method validates the selected target and backend immediately.
    /// [`Self::run`] later requires the registered Enclaves to match the image's exact membership and immutable backing.
    ///
    /// # Errors
    ///
    /// Returns a preflight setup failure if the requested target or backend differs from the compiled image.
    pub fn for_federate(
        image: FederateImageView<'static>,
        target: TargetId<'static>,
        runtime: RuntimeBackendId<'static>,
        options: ExecutionOptions,
    ) -> Result<Self, HostedFailure> {
        if image.target() != target || image.runtime() != runtime {
            return Err(HostedFailure {
                enclave: None,
                operation: WorkerPhase::Preflight,
                cause: FailureCause::Setup("compiled target or runtime mismatch".into()),
            });
        }
        let mut runner = Self::new(options);
        runner.declared = Some(image.enclave_views().collect());
        Ok(runner)
    }
    /// Returns an observer of this runner's eventual execution before any thread launches.
    ///
    /// The observer retains diagnostics without acquiring worker handles or stop authority.
    pub fn observer(&self) -> ExecutionObserver {
        ExecutionObserver(self.control.clone())
    }
    /// Returns external stop authority and status observation before this runner enters `run()`.
    /// The handle owns no application or native thread. Dropping it does not request stop.
    pub fn handle(&self) -> ExecutionHandle {
        ExecutionHandle(self.control.clone())
    }
    /// Registers definition `D`, execution `profile`, `clock`, and an authored binding constructor.
    ///
    /// `D` supplies the common compiler-selected schedule, storage, gate, and binding types.
    /// The adapter calls `initialize_bindings` on the assigned worker after every Enclave completes resource preparation.
    /// Its argument permits generated state initialization and supplies the validated execution epoch.
    /// The returned bindings need no `Send` implementation because they remain on that worker.
    /// Native input values require `Send + 'static` because producers transfer them through the worker's bounded inbox.
    /// Use [`Self::add_with_resources`] when binding storage must exist before any authored factory executes.
    ///
    /// The returned input handle remains unavailable to external producers until startup succeeds.
    /// Clock, profile, capacity, and factory failures are retained by the execution after [`Self::run`].
    ///
    /// # Errors
    ///
    /// Returns `StaleIdentity` for duplicate Enclave registration or different execution epochs across workers.
    pub fn add<D>(
        &mut self,
        profile: ExecutionProfile,
        clock: C,
        initialize_bindings: impl FnOnce(&InitializationContext) -> Result<D::Bindings, ExecutionError>
            + Send
            + 'static,
    ) -> Result<WorkerInputs<SharedGate<D::Gate>, C>, HostedFailure>
    where
        D: ApplicationDefinition + 'static,
        D::Gate: IngressGate + Send + 'static,
        <D::Gate as IngressGate>::Value: Send + 'static,
        D::Bindings: IngressBinding<<D::Gate as IngressGate>::Value>,
    {
        self.add_with_resources::<D, ()>(
            profile,
            clock,
            |_| Ok(()),
            move |context, ()| initialize_bindings(context.initialization()),
        )
    }
    /// Registers separate resource and authored binding constructors for definition `D`.
    ///
    /// `profile` selects the execution epoch and pacing policy; `clock` maps that epoch to physical time.
    /// The adapter calls `prepare_binding_resources(epoch)` during preflight on the assigned worker.
    /// Its result `R` can contain bounded payload pools, lease backing, or other binding storage.
    /// All workers retain those results before any authored factory executes.
    ///
    /// The adapter then calls `initialize_bindings(context, binding_resources)` on that same worker.
    /// `context` supplies validated identity and prepared peer route destinations.
    /// Both constructor closures cross the thread boundary and require `Send`.
    /// Their results require no `Send` implementation because they remain on the worker.
    /// Native input values require `Send + 'static` because the inbox transfers them between threads.
    ///
    /// The returned input handle becomes externally available after all factories succeed.
    /// Resource, clock, profile, capacity, and factory failures are retained by the execution after [`Self::run`].
    ///
    /// # Errors
    ///
    /// Returns `StaleIdentity` for duplicate Enclave registration or a mismatch between registered execution epochs.
    pub fn add_with_resources<D, R: 'static>(
        &mut self,
        profile: ExecutionProfile,
        clock: C,
        prepare_binding_resources: impl FnOnce(ExecutionEpoch) -> Result<R, ExecutionError>
            + Send
            + 'static,
        initialize_bindings: impl FnOnce(FactoryContext<'_>, R) -> Result<D::Bindings, ExecutionError>
            + Send
            + 'static,
    ) -> Result<WorkerInputs<SharedGate<D::Gate>, C>, HostedFailure>
    where
        D: ApplicationDefinition + 'static,
        D::Gate: IngressGate + Send + 'static,
        <D::Gate as IngressGate>::Value: Send + 'static,
        D::Bindings: IngressBinding<<D::Gate as IngressGate>::Value>,
    {
        let entry = worker::entry(
            |clock, _| Ok((Driver::new(clock), worker::Sequential)),
            move || DefinedResources::<D>::prepare(profile),
            BindingSetup::prepare_resources(prepare_binding_resources)
                .initialize_bindings(initialize_bindings),
        );
        self.register::<D>(profile.epoch, clock, entry)
    }

    /// Registers an Enclave with a bounded batch driver and parallel-capable bindings.
    ///
    /// `width` selects the maximum number of simultaneous invocation tickets.
    /// `LANES` and `JOURNAL` provide backing for those tickets and each lane's commands.
    /// The worker checks these limits against the compiled schedule during preflight.
    /// It prepares binding resources before any authored factory executes.
    /// The runner prepares the helper pool and journals. The initializer returns ordinary bindings.
    /// The returned input handle becomes available after every worker completes initialization.
    ///
    /// # Errors
    ///
    /// Returns `StaleIdentity` for duplicate registration or inconsistent execution epochs.
    /// Preflight and initializer failures appear in the execution report from [`Self::run`].
    #[cfg(feature = "parallel")]
    pub fn add_parallel_with_resources<D, R: 'static, B, const LANES: usize, const JOURNAL: usize>(
        &mut self,
        profile: ExecutionProfile,
        clock: C,
        width: u32,
        prepare_binding_resources: impl FnOnce(ExecutionEpoch) -> Result<R, ExecutionError>
            + Send
            + 'static,
        initialize_bindings: impl FnOnce(FactoryContext<'_>, R) -> Result<B, ExecutionError>
            + Send
            + 'static,
    ) -> Result<WorkerInputs<SharedGate<D::Gate>, C>, HostedFailure>
    where
        D: ApplicationDefinition + 'static,
        D::Gate: IngressGate + Send + 'static,
        <D::Gate as IngressGate>::Value: Send + 'static,
        B: FrameBindings + IngressBinding<<D::Gate as IngressGate>::Value>,
        B::Journal: Send,
        for<'a> B::Frame<'a>: Send,
    {
        let entry = worker::entry(
            move |clock, start| {
                Self::prepare_batch_driver::<D, B::Journal, LANES, JOURNAL>(clock, start, width)
            },
            move || DefinedResources::<D>::prepare(profile),
            BindingSetup::prepare_resources(prepare_binding_resources)
                .initialize_bindings(initialize_bindings),
        );
        self.register::<D>(profile.epoch, clock, entry)
    }

    /// Registers the complete compiler-generated local deployment with one clock.
    ///
    /// `parts` owns every Enclave selected by the build script, including its deferred state factories.
    /// Registration binds `clock` to the epoch from `parts` for all workers and external inputs.
    /// Pass [`NativeClock::new()`] or the source returned by `ManualClock::new(domain)`.
    /// Generated construction registers every compiled member without application-side enumeration.
    /// The returned exports name authored components and actions independently of Enclave partitioning.
    /// External input access remains closed until every worker completes successful initialization.
    ///
    /// This runner must contain no previous Enclave registrations.
    /// Registration retains resources without starting workers or invoking authored factories.
    /// [`Self::run`] verifies exact compiled membership and route pairing before worker launch.
    /// Use [`Self::add_prepared_enclave`] for explicit per-Enclave platform assembly.
    ///
    /// # Errors
    ///
    /// Returns a preflight failure for previous registration, incompatible compiled membership, or a member registration failure.
    /// A failed aggregate registration prevents subsequent execution of an incomplete deployment.
    pub fn add_prepared_deployment<P>(
        &mut self,
        parts: P,
        clock: impl DeploymentClock<Clock = C>,
    ) -> Result<P::Inputs, HostedFailure>
    where
        P: PreparedDeployment<Self>,
    {
        let mut images = Vec::new();
        parts.visit_enclaves(|image| images.push(image.enclave().reborrow()));
        if !self.recipes.is_empty()
            || self.declared.as_ref().is_some_and(|declared| {
                declared.len() != images.len()
                    || declared
                        .iter()
                        .any(|expected| !images.iter().any(|image| image.same_backing(expected)))
            })
        {
            let failure = HostedFailure {
                enclave: None,
                operation: WorkerPhase::Preflight,
                cause: FailureCause::Setup(
                    "aggregate registration requires an empty runner with matching compiled membership".into(),
                ),
            };
            self.coordinator.fail(failure.clone());
            return Err(failure);
        }
        let result = clock
            .into_clock(parts.epoch(), &self.control.failure)
            .map_err(|error| HostedFailure {
                enclave: None,
                operation: WorkerPhase::Preflight,
                cause: FailureCause::Runtime(error),
            })
            .and_then(|(clock, run)| {
                self.declared = Some(images);
                let inputs = parts.register(self, &clock)?;
                self.clock_run = run;
                Ok(inputs)
            });
        result.inspect_err(|failure| self.coordinator.fail(failure.clone()))
    }

    /// Registers one complete compiler-generated Enclave part with its deployment clock.
    ///
    /// `parts` comes from a generated `DeploymentParts::prepare` result.
    /// Its definition selects the retained machine, admission backing, binding storage, and platform lease policy.
    /// Generated default state factories come from the authored reactor declarations.
    /// Call `parts.with_state_factories(...)` before registration to replace those factories.
    /// `clock` maps the retained execution epoch to physical time.
    ///
    /// Registration transfers the existing storage without invoking factories or constructing another machine.
    /// The assigned worker creates required source pools before the resource barrier.
    /// After that barrier, generated initialization creates state and attaches all compiled peer routes.
    /// Reactions start only after every registered Enclave completes initialization.
    ///
    /// The compiler infers all type arguments from `parts`.
    /// Binding resources created on the worker require no `Send` implementation.
    /// Use [`Self::add_with_binding_setup`] for explicit pool backing or custom binding resource construction.
    ///
    /// # Errors
    ///
    /// Returns `StaleIdentity` for duplicate Enclave registration or inconsistent execution epochs.
    /// Resource and initializer failures appear in the report returned by [`Self::run`].
    pub fn add_prepared_enclave<P, B>(
        &mut self,
        parts: P,
        clock: C,
    ) -> Result<PreparedInputs<P, C>, HostedFailure>
    where
        P: PreparedEnclave + 'static,
        for<'a> P: InitializeEnclave<FactoryContext<'a>, Bindings = B>,
        P::BindingResources: Send + 'static,
        P::PreparedResources: 'static,
        P::Definition: ApplicationDefinition<Storage: Send>,
        PreparedGate<P>: IngressGate<Value: Send + 'static> + Send + 'static,
        B: Bindings<()> + IngressBinding<<PreparedGate<P> as IngressGate>::Value>,
    {
        let (execution_resources, binding_resources) = parts.into_parts();
        self.add_with_binding_setup(
            execution_resources,
            clock,
            BindingSetup::prepare_resources(move |epoch| {
                P::prepare_bindings(binding_resources, epoch)
            })
            .initialize_bindings(|context, resources| {
                P::initialize_bindings(resources, context.initialization(), &context)
            }),
        )
    }

    /// Registers a generated Enclave with compiler-selected parallel storage.
    ///
    /// Pass one Enclave's prepared parts, the deployment clock, and a positive `worker_limit`.
    /// The runtime caps this limit by the Enclave's compiled invocation capacity.
    /// A width of one uses the ordinary Enclave driver and starts no callback helpers.
    /// Larger widths prepare a pool with that many helpers before state initialization.
    ///
    /// Enable `PortableOptions::infer_parallel_lanes` in the build script to size each Enclave from its graph.
    /// The compiler counts distinct reactor owners at each dependency level.
    /// It excludes deadline and external-effect reactions from that count.
    /// Each lane's command journal uses the compiled `commands_per_invocation` budget.
    ///
    /// For example, register a generated Source Enclave with up to four callback workers:
    ///
    /// ```ignore
    /// deployment.add_prepared_parallel_enclave(parts.source, clock.clone(), 4)?;
    /// ```
    ///
    /// Use [`Self::add_prepared_parallel_enclave_with_limits`] to specify every capacity explicitly.
    ///
    /// # Errors
    ///
    /// Returns registration identity errors immediately.
    /// The joined report retains invalid limits, thread creation failures, and initialization failures.
    #[cfg(feature = "parallel")]
    pub fn add_prepared_parallel_enclave<P: PreparedParallelEnclave<Self>>(
        &mut self,
        parts: P,
        clock: C,
        worker_limit: u32,
    ) -> Result<P::Inputs, HostedFailure> {
        parts.register_parallel(self, &clock, worker_limit)
    }

    /// Registers a generated Enclave with caller-selected batch storage.
    ///
    /// # Choose the batch limits
    ///
    /// - `width` is the maximum number of callbacks in flight in this Enclave.
    ///   Choose a positive value that fits both `LANES` and the compiled `active_invocations` limit.
    ///   Width one runs callbacks on the Enclave thread. Larger widths create that many helper threads.
    /// - `LANES` is the compile-time number of storage slots for in-flight callbacks.
    ///   Set it to `width` for a fixed configuration, or to the largest width you plan to select at runtime.
    /// - `JOURNAL` is the compile-time command capacity **per lane**, in commands.
    ///   Set it to at least the compiled `commands_per_invocation` limit.
    ///
    /// The build script sets both compiled limits through `PortableOptions`.
    /// For example, compile with `active_invocations = 2` and `commands_per_invocation = 16`.
    /// With the resulting generated parts and clock in scope, register the Source Enclave in `main`:
    ///
    /// ```ignore
    /// const LANES: usize = 2;
    /// const COMMANDS_PER_LANE: usize = 16;
    /// let width = 2;
    /// deployment.add_prepared_parallel_enclave_with_limits::<_, _, LANES, COMMANDS_PER_LANE>(
    ///     parts.source,
    ///     clock.clone(),
    ///     width,
    /// )?;
    /// ```
    ///
    /// Actual overlap depends on ready callbacks at the same logical tag and compiler dependency level.
    /// Deadline and external-effect callbacks use the sequential timing path.
    /// The remaining deployment members can use ordinary prepared registration.
    /// Prepared storage and native input cross worker boundaries.
    /// Parallel callback frames and journals cross helper thread boundaries.
    ///
    /// # Errors
    ///
    /// Returns registration identity errors immediately.
    /// The joined report retains invalid limits, thread creation failures, and initialization failures.
    #[cfg(feature = "parallel")]
    pub fn add_prepared_parallel_enclave_with_limits<
        P,
        B,
        const LANES: usize,
        const JOURNAL: usize,
    >(
        &mut self,
        parts: P,
        clock: C,
        width: u32,
    ) -> Result<PreparedInputs<P, C>, HostedFailure>
    where
        P: PreparedEnclave + 'static,
        for<'a> P: InitializeEnclave<FactoryContext<'a>, Bindings = B>,
        P::BindingResources: Send + 'static,
        P::PreparedResources: 'static,
        P::Definition: ApplicationDefinition<Storage: Send>,
        PreparedGate<P>: IngressGate<Value: Send + 'static> + Send + 'static,
        B: for<'a> FrameBindings<Frame<'a>: Send, Journal: Send>
            + IngressBinding<<PreparedGate<P> as IngressGate>::Value>,
    {
        let (execution_resources, binding_resources) = parts.into_parts();
        let epoch = execution_resources.profile().epoch;
        let entry = worker::entry(
            move |clock, start| {
                Self::prepare_batch_driver::<P::Definition, B::Journal, LANES, JOURNAL>(
                    clock, start, width,
                )
            },
            move || Ok(execution_resources),
            BindingSetup::prepare_resources(move |epoch| {
                P::prepare_bindings(binding_resources, epoch)
            })
            .initialize_bindings(|context, resources| {
                P::initialize_bindings(resources, context.initialization(), &context)
            }),
        );
        self.register::<P::Definition>(epoch, clock, entry)
    }

    /// Validates batch limits before the worker constructs any authored state.
    #[cfg(feature = "parallel")]
    fn prepare_batch_driver<
        D: ApplicationDefinition,
        J: Default,
        const LANES: usize,
        const JOURNAL: usize,
    >(
        clock: C,
        start: &worker::WorkerStart,
        width: u32,
    ) -> Result<(BatchDriver<C, (), LANES, JOURNAL>, RayonExecutor<J, LANES>), ExecutionError> {
        let capacities = D::schedule().local().capacities;
        if width > capacities.active_invocations {
            return Err(ExecutionError::Capacity {
                resource: "compiled invocation slots",
            });
        }
        if JOURNAL < capacities.commands_per_invocation as usize {
            return Err(ExecutionError::Capacity {
                resource: "batch driver journals",
            });
        }
        let driver = BatchDriver::new(clock, width)?;
        let executor =
            RayonExecutor::new(width as usize, &start.control, &start.signal, start.enclave)?;
        Ok((driver, executor))
    }

    /// Registers explicit execution resources, a deployment clock, and custom binding setup for one Enclave.
    ///
    /// `execution_resources` owns the machine and admission backing already created by portable preparation.
    /// The worker consumes this owner without reconstructing its storage.
    /// `clock` maps the retained execution epoch to physical time.
    /// `binding_setup` supplies the resource preparation and binding initialization constructors through [`BindingSetup`].
    ///
    /// The worker prepares binding resources before the resource barrier.
    /// It initializes authored state and bindings after every registered Enclave completes resource preparation.
    /// The constructors cross the thread boundary and require `Send + 'static`.
    /// Their results remain on that worker and require no `Send` implementation.
    ///
    /// The compiler infers `D` from `execution_resources` and infers `R` and `B` from the constructors.
    /// The returned input handle becomes externally available after all workers initialize their bindings.
    /// Constructor failures are retained in the execution report after [`Self::run`].
    ///
    /// # Errors
    ///
    /// Returns `StaleIdentity` for duplicate Enclave registration or a mismatch between registered execution epochs.
    pub fn add_with_binding_setup<D, R: 'static, B>(
        &mut self,
        execution_resources: DefinedResources<D>,
        clock: C,
        binding_setup: BindingSetup<
            impl FnOnce(ExecutionEpoch) -> Result<R, ExecutionError> + Send + 'static,
            impl FnOnce(FactoryContext<'_>, R) -> Result<B, ExecutionError> + Send + 'static,
        >,
    ) -> Result<WorkerInputs<SharedGate<D::Gate>, C>, HostedFailure>
    where
        D: ApplicationDefinition,
        D::Storage: Send,
        D::Gate: IngressGate + Send + 'static,
        <D::Gate as IngressGate>::Value: Send + 'static,
        B: Bindings<()> + IngressBinding<<D::Gate as IngressGate>::Value>,
    {
        let epoch = execution_resources.profile().epoch;
        let entry = worker::entry(
            |clock, _| Ok((Driver::new(clock), worker::Sequential)),
            move || Ok(execution_resources),
            binding_setup,
        );
        self.register::<D>(epoch, clock, entry)
    }

    /// Records one Enclave and its deferred worker entry.
    fn register<D: ApplicationDefinition>(
        &mut self,
        epoch: ExecutionEpoch,
        clock: C,
        entry: impl FnOnce(worker::WorkerStart, C, &worker::PreparedInput<D>) + Send + 'static,
    ) -> Result<WorkerInputs<SharedGate<D::Gate>, C>, HostedFailure>
    where
        D::Gate: IngressGate<Value: Send + 'static> + Send + 'static,
    {
        let image = D::schedule();
        let enclave = image.enclave().enclave_id();
        if self.recipes.contains_key(&enclave)
            || self.epoch.is_some_and(|existing| existing != epoch)
        {
            return Err(HostedFailure {
                enclave: Some(enclave),
                operation: WorkerPhase::Preflight,
                cause: FailureCause::Runtime(ExecutionError::StaleIdentity),
            });
        }
        let inputs = WorkerInputs {
            prepared: Arc::new(OnceLock::new()),
            control: self.control.clone(),
            clock: clock.clone(),
            sender: None,
        };
        let prepared_input = inputs.prepared.clone();
        self.destinations.insert::<D>(&inputs);
        let mut report = WorkerReport::default();
        report.execution.effects = image
            .enclave()
            .reactors()
            .keys()
            .map(|key| {
                (
                    key,
                    EffectSummary {
                        commitments: 0,
                        failed: false,
                        unknown: false,
                    },
                )
            })
            .collect();
        let (reply, received) = crossbeam_channel::bounded(1);
        self.coordinator.workers.insert(
            enclave,
            WorkerRecord::new(report, self.control.options.deadlines.enabled(), reply),
        );
        let routes = image
            .enclave()
            .routes()
            .keys()
            .map(|route| D::REGISTRY.route(route))
            .collect();
        let diagnostics = self.diagnostics;
        self.recipes.insert(
            enclave,
            Recipe {
                routes,
                image,
                output: Default::default(),
                #[cfg(feature = "output-observation")]
                origin: clock.observation_origin(),
                run: Box::new(move |control, signal, destinations, output| {
                    #[cfg(feature = "output-observation")]
                    if let Some(service) = &output {
                        service.attach(signal.clone());
                    }
                    entry(
                        worker::WorkerStart {
                            output,
                            diagnostics,
                            access: WorkerControl::new(control.clone(), received),
                            control,
                            signal,
                            enclave,
                            epoch,
                            destinations,
                        },
                        clock,
                        &prepared_input,
                    )
                }),
            },
        );
        self.epoch = Some(epoch);
        Ok(inputs)
    }
    /// Select a reactor by its compiled instance path, independently of Enclave placement.
    #[cfg(feature = "output-observation")]
    pub fn output_observer_by_name(
        &mut self,
        name: &str,
    ) -> Result<crate::OutputObserver, crate::ObserveError> {
        let mut matches = self.recipes.iter().flat_map(|(&id, recipe)| {
            let image = recipe.image.enclave();
            image.reactors().iter().filter_map(move |(key, reactor)| {
                (image
                    .required_binding_id(reactor.state_binding())
                    .as_str()
                    .strip_prefix("state/")
                    == Some(name))
                .then_some((id, key))
            })
        });
        let (enclave, reactor) = matches.next().ok_or(crate::ObserveError::UnknownOwner)?;
        if matches.next().is_some() {
            return Err(crate::ObserveError::UnknownOwner);
        }
        self.output_observer(enclave, reactor)
    }

    /// Register passive observation after adding the Enclave and before launch.
    /// Handles for the same reactor share a single request slot.
    #[cfg(feature = "output-observation")]
    pub fn output_observer(
        &mut self,
        enclave: EnclaveId<'static>,
        reactor: boomerang_runtime_types::image::ReactorIndex,
    ) -> Result<crate::OutputObserver, crate::ObserveError> {
        let recipe = self
            .recipes
            .get_mut(&enclave)
            .ok_or(crate::ObserveError::UnknownOwner)?;
        if recipe.image.enclave().reactors().get(reactor).is_none() {
            return Err(crate::ObserveError::UnknownOwner);
        }
        let service = recipe.output.get_or_insert_with(|| {
            super::output::Service::new(
                self.epoch.unwrap(),
                enclave,
                recipe.origin,
                self.control.clone(),
            )
        });
        Ok(service.observer(reactor))
    }
    /// Runs deployment coordination on this caller until every launched Enclave worker joins.
    ///
    /// This entrypoint validates route pairing and optional compiled-Federate membership before launch.
    /// Each worker prepares resources before any factory executes. Every factory finishes before reactions start.
    /// The calling thread handles lifecycle events and optional deadline inspection throughout execution and cleanup.
    /// Obtain [`Self::handle`] before this call for external stop requests and immediate failure observation.
    /// A non-returning factory, callback, or destructor prevents this call from returning.
    /// Observers still expose coordinator-selected failures while such an operation remains blocked.
    pub fn run(mut self) -> super::JoinedReport {
        let identities: Vec<_> = self.recipes.keys().copied().collect();
        let epoch = self.epoch.unwrap_or(ExecutionEpoch(0));
        if let Err(error) = self.coordinator.initialize(epoch, identities.clone()) {
            self.coordinator.fail(HostedFailure {
                enclave: None,
                operation: WorkerPhase::Preflight,
                cause: FailureCause::Runtime(error),
            });
        }
        if let Some(failure) = self.control.detail.get() {
            self.coordinator.fail(failure.as_ref().clone());
        }
        let signals =
            HostedSignal::group_with_failure(self.recipes.len(), self.control.failure.clone());
        assert!(
            self.control.signals.set(signals.clone()).is_ok(),
            "one deployment launch"
        );
        if let Some(signal) = signals.first() {
            let weak = Arc::downgrade(&self.control);
            let ids = identities.clone();
            signal.observe_failure(move |index, error, detail| {
                let control = weak.upgrade()?;
                control.retain_failure(ids[index], error, detail);
                control.failure()
            });
        }
        if let Err(error) = C::attach(&self.clock_run, &signals) {
            self.coordinator.fail(HostedFailure {
                enclave: None,
                operation: WorkerPhase::Preflight,
                cause: FailureCause::Runtime(error),
            });
        }
        let selected: Vec<_> = self
            .recipes
            .values()
            .map(
                |recipe| boomerang_runtime::execution::deployment::SelectedEnclave {
                    image: recipe.image.reborrow(),
                    routes: tinymap::TinyMapRef::from_slice(&recipe.routes),
                },
            )
            .collect();
        let validation = boomerang_runtime::execution::deployment::validate_local_routes(&selected)
            .map_err(|error| HostedFailure {
                enclave: None,
                operation: WorkerPhase::Preflight,
                cause: FailureCause::Setup(error.to_string()),
            })
            .and_then(|()| {
                if let Some(declared) = &self.declared {
                    if declared.len() != self.recipes.len()
                        || declared.iter().any(|image| {
                            !self
                                .recipes
                                .get(&image.enclave_id())
                                .is_some_and(|recipe| recipe.image.enclave().same_backing(image))
                        })
                    {
                        return Err(HostedFailure {
                            enclave: None,
                            operation: WorkerPhase::Preflight,
                            cause: FailureCause::Setup(
                                "selected Enclaves do not match the compiled Federate".into(),
                            ),
                        });
                    }
                }
                if cfg!(panic = "abort") {
                    return Err(HostedFailure {
                        enclave: None,
                        operation: WorkerPhase::Preflight,
                        cause: FailureCause::Setup(
                            "hosted panic supervision requires unwinding panics".into(),
                        ),
                    });
                }
                Ok(())
            });
        if let Err(failure) = validation {
            self.coordinator.fail(failure);
        }
        let destinations = Arc::new(self.destinations);
        for ((enclave, recipe), signal) in self.recipes.into_iter().zip(signals) {
            if self.control.status() != TerminalStatus::Pending {
                break;
            }
            let control = self.control.clone();
            let destinations = destinations.clone();
            match self.control.options.launcher.launch(
                enclave.as_str().into(),
                Box::new(crate::worker::prepare(move || {
                    (recipe.run)(control, signal, destinations, recipe.output)
                })),
            ) {
                Ok(handle) => {
                    self.coordinator
                        .workers
                        .get_mut(&enclave)
                        .expect("registered worker")
                        .handle = Some(handle);
                }
                Err(error) => {
                    self.coordinator.fail(HostedFailure {
                        enclave: Some(enclave),
                        operation: WorkerPhase::Preflight,
                        cause: FailureCause::Launch(error.to_string()),
                    });
                    break;
                }
            }
        }
        drop(destinations);
        for enclave in identities {
            if self.coordinator.workers[&enclave].handle.is_none() {
                self.coordinator.exited(enclave, false);
            }
        }
        if let Err(error) = self.coordinator.launch_complete() {
            self.coordinator.fail(HostedFailure {
                enclave: None,
                operation: WorkerPhase::Preflight,
                cause: FailureCause::Runtime(error),
            });
        }
        self.coordinator.run()
    }
}

impl<C: HostedClock> DeploymentRegistrar for DeploymentRunner<C> {
    type Configuration = C;
    type Error = HostedFailure;
}

impl<C: HostedClock, P, B> EnclaveRegistrar<P> for DeploymentRunner<C>
where
    P: PreparedEnclave + 'static,
    for<'a> P: InitializeEnclave<FactoryContext<'a>, Bindings = B>,
    P::BindingResources: Send + 'static,
    P::PreparedResources: 'static,
    P::Definition: ApplicationDefinition<Storage: Send>,
    PreparedGate<P>: IngressGate<Value: Send + 'static> + Send + 'static,
    B: Bindings<()> + IngressBinding<<PreparedGate<P> as IngressGate>::Value>,
{
    type Inputs = PreparedInputs<P, C>;

    fn register_enclave(
        &mut self,
        parts: P,
        configuration: &C,
    ) -> Result<Self::Inputs, HostedFailure> {
        self.add_prepared_enclave(parts, configuration.clone())
    }
}

#[cfg(feature = "parallel")]
impl<C: HostedClock, P, B, const LANES: usize, const JOURNAL: usize>
    ParallelEnclaveRegistrar<P, LANES, JOURNAL> for DeploymentRunner<C>
where
    P: PreparedEnclave + 'static,
    for<'a> P: InitializeEnclave<FactoryContext<'a>, Bindings = B>,
    P::BindingResources: Send + 'static,
    P::PreparedResources: 'static,
    P::Definition: ApplicationDefinition<Storage: Send>,
    PreparedGate<P>: IngressGate<Value: Send + 'static> + Send + 'static,
    B: for<'a> FrameBindings<Frame<'a>: Send, Journal: Send>
        + IngressBinding<<PreparedGate<P> as IngressGate>::Value>,
{
    type Inputs = PreparedInputs<P, C>;

    fn register_parallel_enclave(
        &mut self,
        parts: P,
        configuration: &C,
        worker_limit: u32,
    ) -> Result<Self::Inputs, HostedFailure> {
        let lane_limit = u32::try_from(LANES).unwrap_or(u32::MAX);
        let width = worker_limit.min(lane_limit);
        if width == 1 {
            return self.add_prepared_enclave(parts, configuration.clone());
        }
        self.add_prepared_parallel_enclave_with_limits::<_, _, LANES, JOURNAL>(
            parts,
            configuration.clone(),
            width,
        )
    }
}
