//! Shared ownership, construction, execution, and native admission for portable applications.

use super::{Application, ApplicationDefinition, Enclave, IngressEnclave, InitializationContext};
use crate::{
    error::{AdmissionError, ExecutionError, SetupError},
    execution::{
        driver::{Bindings, Driver, DriverStep, ExecutionPolicy},
        failure::{DeterministicSignal, FailureSignal},
        ingress::{IngressBinding, IngressGate},
        input::{InputBinding, InputError, InputRejection},
        setup::{ExecutionProfile, Prepared},
        timing::Clock,
    },
    sched::{
        admission::{AdmissionExt, AdmissionGate, NativeInput, Reservation},
        effects::{EffectSummary, NoDeferred},
        lifecycle::{IdlePolicy, StopRequest},
        machine::Machine,
    },
    storage::scheduler::SchedulerStorage,
    time::{ExecutionEpoch, Tag},
};
use boomerang_runtime_types::image::{ActionIndex, EnclaveId, ReactorIndex};
use core::marker::PhantomData;

/// Prepared resources for a generated definition. The marker preserves deployment identity until initialization.
pub type DefinedResources<D, G = <D as ApplicationDefinition>::Gate> =
    ApplicationResources<'static, <D as ApplicationDefinition>::Storage, G, D>;

/// An initialized application with the storage and default bindings of a generated definition.
pub type DefinedInstance<
    D,
    C,
    F = DeterministicSignal,
    G = <D as ApplicationDefinition>::Gate,
    B = <D as ApplicationDefinition>::Bindings,
    X = Driver<C>,
> = ApplicationInstance<'static, <D as ApplicationDefinition>::Storage, C, F, G, B, X>;

/// Construct a generated application after the runtime validates its resources.
pub fn instantiate<D: ApplicationDefinition, C: Clock, F: FailureSignal>(
    profile: ExecutionProfile,
    clock: C,
    signal: F,
    factory: impl FnOnce(&InitializationContext) -> Result<D::Bindings, ExecutionError>,
) -> Result<DefinedInstance<D, C, F>, SetupError<'static>> {
    instantiate_with_diagnostics::<D, _, _>(profile, clock, signal, Default::default(), factory)
}

/// Select diagnostics before validation and state construction.
pub fn instantiate_with_diagnostics<D: ApplicationDefinition, C: Clock, F: FailureSignal>(
    profile: ExecutionProfile,
    clock: C,
    signal: F,
    diagnostics: crate::diagnostics::Diagnostics,
    factory: impl FnOnce(&InitializationContext) -> Result<D::Bindings, ExecutionError>,
) -> Result<DefinedInstance<D, C, F>, SetupError<'static>> {
    DefinedResources::<D>::prepare(profile)
        .inspect_err(|_| {
            #[cfg(feature = "diagnostics")]
            diagnostics.emit(
                D::schedule().enclave().enclave_id().as_str(),
                profile.epoch,
                crate::diagnostics::Event::Failure("setup"),
            );
        })?
        .with_diagnostics(diagnostics)
        .initialize(clock, signal, factory)
        .map_err(SetupError::Factory)
}

/// A validated machine and its admission gate before reactor initialization.
///
/// The schedule and backing storage can borrow data from the caller.
/// Only generated deployments need a definition marker to identify the prepared member.
pub struct ApplicationResources<'i, S: SchedulerStorage, G, D = ()> {
    /// Scheduler and storage for this execution.
    machine: Machine<'i, S, NoDeferred>,
    /// Admission backing for the same schedule and epoch.
    gate: G,
    /// Preserve the identity of a generated definition across gate replacement.
    definition: PhantomData<fn() -> D>,
}

impl<D: ApplicationDefinition> DefinedResources<D> {
    /// Check generated metadata before allocating storage or invoking a state factory.
    pub fn prepare(profile: ExecutionProfile) -> Result<Self, SetupError<'static>> {
        if profile.allow_execute_late && !D::ALLOW_EXECUTE_LATE {
            return Err(SetupError::Unsupported {
                capability: "execute-late permission",
            });
        }
        let prepared = Prepared::new(D::schedule(), profile, D::REGISTRY, false)?;
        let storage = match D::storage() {
            Ok(storage) => storage,
            Err(_) => {
                return Err(SetupError::Capacity {
                    resource: "scheduler storage",
                })
            }
        };
        Self::assemble(prepared, storage, |machine| {
            D::admission(machine.image().reborrow(), profile.epoch).map_err(|_| {
                SetupError::Capacity {
                    resource: "admission storage",
                }
            })
        })
    }
}

impl<D: ApplicationDefinition, G: AdmissionGate> DefinedResources<D, G> {
    /// Initializes the definition's callback type with the retained machine and selected gate.
    ///
    /// `factory` borrows the initialization context after platform setup and admission identity validation.
    pub fn initialize<C: Clock, F: FailureSignal>(
        self,
        clock: C,
        signal: F,
        factory: impl FnOnce(&InitializationContext) -> Result<D::Bindings, ExecutionError>,
    ) -> Result<DefinedInstance<D, C, F, G>, ExecutionError> {
        self.initialize_with_bindings(clock, signal, factory)
    }
}

/// Prepare a borrowed or static schedule with caller-supplied storage.
impl<'i, S: SchedulerStorage, G: AdmissionGate> ApplicationResources<'i, S, G> {
    /// Consume the validated schedule and verify the supplied storage and admission gate.
    pub fn new(prepared: Prepared<'i>, storage: S, gate: G) -> Result<Self, SetupError<'i>> {
        Self::assemble(prepared, storage, |_| Ok(gate))
    }
}

impl<'i, S: SchedulerStorage, G: AdmissionGate, D> ApplicationResources<'i, S, G, D> {
    /// Check gate identity against the actual machine before platform setup.
    // Inline both construction stages to limit temporary stack frames on Arm.
    #[inline(always)]
    fn assemble(
        prepared: Prepared<'i>,
        storage: S,
        admission: impl FnOnce(&Machine<'i, S, NoDeferred>) -> Result<G, SetupError<'i>>,
    ) -> Result<Self, SetupError<'i>> {
        let machine = Machine::new(prepared, storage, NoDeferred)?;
        let mut gate = admission(&machine)?;
        if !gate.with(|state| state.matches(machine.image(), machine.profile().epoch)) {
            return Err(SetupError::AdmissionIdentity);
        }
        Ok(Self {
            machine,
            gate,
            definition: PhantomData,
        })
    }

    /// Stop when the application becomes idle. Apply an optional logical timeout.
    pub fn stop_when_idle(
        &mut self,
        timeout: Option<core::time::Duration>,
    ) -> Result<(), ExecutionError> {
        self.machine.set_idle_policy(IdlePolicy::StopWhenIdle)?;
        if let Some(delay) = timeout {
            self.machine.set_application_timeout(delay)?;
        }
        Ok(())
    }

    /// Select a platform sink before the factory receives its context.
    pub fn with_diagnostics(mut self, diagnostics: crate::diagnostics::Diagnostics) -> Self {
        self.machine.diagnostics = diagnostics;
        self
    }

    /// Attach observations before any callback runs.
    pub fn observe(&mut self, observer: crate::telemetry::Observer) {
        self.machine.observe(observer);
    }

    /// Returns the execution profile retained by this owner's validated machine.
    pub fn profile(&self) -> ExecutionProfile {
        self.machine.profile()
    }

    /// Borrows the retained admission resource for platform setup.
    pub fn gate_mut(&mut self) -> &mut G {
        &mut self.gate
    }

    /// Wraps the prepared gate without reconstructing machine or admission storage.
    ///
    /// `wrap` consumes the gate and returns the selected platform wrapper or its setup failure.
    /// The wrapper must preserve the canonical admission backing and its synchronization contract.
    /// A different image or epoch returns [`ExecutionError::StaleIdentity`] before authored initialization.
    pub fn map_gate<G2: AdmissionGate>(
        self,
        wrap: impl FnOnce(G) -> Result<G2, ExecutionError>,
    ) -> Result<ApplicationResources<'i, S, G2, D>, ExecutionError> {
        let mut gate = wrap(self.gate)?;
        if !gate.with(|state| state.matches(self.machine.image(), self.machine.profile().epoch)) {
            return Err(ExecutionError::StaleIdentity);
        }
        Ok(ApplicationResources {
            machine: self.machine,
            gate,
            definition: PhantomData,
        })
    }

    /// Initializes a construction-selected callback wrapper without another application definition.
    ///
    /// `clock` supplies execution samples. `signal` retains failures and wake notifications.
    /// `factory` borrows permission for generated state initialization and returns the bindings used by the driver.
    /// The context supplies the validated epoch through [`InitializationContext::epoch`].
    /// The gate identity check precedes the factory because platform setup can replace the gate.
    /// An incompatible image or epoch returns [`ExecutionError::StaleIdentity`].
    pub fn initialize_with_bindings<C: Clock, F: FailureSignal, B: Bindings<()>>(
        self,
        clock: C,
        signal: F,
        factory: impl FnOnce(&InitializationContext) -> Result<B, ExecutionError>,
    ) -> Result<ApplicationInstance<'i, S, C, F, G, B>, ExecutionError> {
        self.initialize_with_driver(Driver::new(clock), signal, factory)
    }

    /// Initializes the retained resources and bindings with a platform-selected execution driver.
    ///
    /// The gate identity check precedes the factory. The driver owns the application's clock.
    pub fn initialize_with_driver<
        C: Clock,
        F: FailureSignal,
        B: Bindings<()>,
        X: ExecutionPolicy<C>,
    >(
        self,
        driver: X,
        signal: F,
        factory: impl FnOnce(&InitializationContext) -> Result<B, ExecutionError>,
    ) -> Result<ApplicationInstance<'i, S, C, F, G, B, X>, ExecutionError> {
        self.try_initialize(driver, signal, factory, core::convert::identity)
    }

    /// Preserve the adapter's factory errors. Convert a stale gate error before calling the factory.
    #[inline(always)]
    pub fn try_initialize<C: Clock, F: FailureSignal, B: Bindings<()>, X: ExecutionPolicy<C>, E>(
        mut self,
        driver: X,
        signal: F,
        factory: impl FnOnce(&InitializationContext) -> Result<B, E>,
        admission_error: impl FnOnce(ExecutionError) -> E,
    ) -> Result<ApplicationInstance<'i, S, C, F, G, B, X>, E> {
        #[cfg(feature = "diagnostics")]
        self.machine
            .record(crate::diagnostics::Event::Lifecycle("initializing"));
        let context = InitializationContext::checked(&self.machine, &mut self.gate)
            .map_err(admission_error)
            .inspect_err(|_| {
                #[cfg(feature = "diagnostics")]
                self.machine
                    .record(crate::diagnostics::Event::Failure("admission"));
            })?;
        let bindings = factory(&context).inspect_err(|_| {
            #[cfg(feature = "diagnostics")]
            self.machine
                .record(crate::diagnostics::Event::Failure("factory"));
        })?;
        #[cfg(feature = "diagnostics")]
        self.machine
            .record(crate::diagnostics::Event::Lifecycle("started"));
        self.machine
            .configure_binding_storage(bindings.direct_ports_match(self.profile().epoch));
        Ok(ApplicationInstance {
            machine: self.machine,
            gate: self.gate,
            signal,
            bindings,
            driver,
            clock_type: PhantomData,
        })
    }
}

/// One running application. The policy owns the clock and advances a single bounded turn.
///
/// Storage and bindings can borrow their backing for the duration of the run.
/// Static deployments also implement [`Enclave`] and can coordinate shutdown across members.
pub struct ApplicationInstance<'i, S: SchedulerStorage, C, F, G, B, X = Driver<C>> {
    /// Scheduler that retains work across driver turns.
    machine: Machine<'i, S, NoDeferred>,
    /// Serializes input admission with scheduler progress.
    gate: G,
    /// Retains the first execution failure.
    signal: F,
    /// Reactor state and callback implementations.
    bindings: B,
    /// Execution strategy that advances the machine.
    driver: X,
    /// Identifies the clock type without storing a second clock.
    clock_type: PhantomData<fn() -> C>,
}

impl<'i, S, C, F, G, B, X> ApplicationInstance<'i, S, C, F, G, B, X>
where
    S: SchedulerStorage,
    C: Clock,
    F: FailureSignal,
    G: AdmissionGate,
    B: Bindings<()>,
    X: ExecutionPolicy<C>,
{
    /// Copy the machine identity for platform decisions outside the execution turn.
    pub fn platform_scope(&self) -> crate::diagnostics::Scope<'i> {
        self.machine.diagnostic_scope()
    }

    /// Resolve a producer wake before reporting the final registration decision.
    fn advance(
        &mut self,
        observed: Option<crate::execution::failure::WakeToken>,
    ) -> Result<DriverStep, ExecutionError> {
        let mut result = self.driver.step(
            &mut self.machine,
            &mut self.gate,
            &self.signal,
            &mut self.bindings,
        );
        if let (Some(token), Ok(DriverStep::Pending { registration, .. })) = (observed, &mut result)
        {
            use crate::execution::failure::WaitRegistration;
            if self.signal.register(token) == WaitRegistration::Ready {
                *registration = WaitRegistration::Ready;
            }
        }
        #[cfg(feature = "diagnostics")]
        self.machine.record_step(&result);
        result
    }

    /// Return the bindings and their final reactor states when the runner finishes.
    pub fn into_bindings(self) -> B {
        self.bindings
    }

    /// Borrow this instance's admission gate and signal for synchronous route delivery.
    pub fn with_ingress<R>(&mut self, submit: impl FnOnce(&mut G, &F) -> R) -> R {
        submit(&mut self.gate, &self.signal)
    }

    /// Acquires a shared ingress handle without exposing callback-owned storage.
    ///
    /// Acquire the handle once during setup. Reuse it across submissions.
    /// `G::clone` must retain the same canonical backing and synchronization boundary.
    /// Hosted `SharedGate` clones its `Arc` handle without copying payloads, admission tables, or callback state.
    pub fn ingress(&self) -> G
    where
        G: crate::execution::ingress::IngressGate + Clone,
    {
        self.gate.clone()
    }

    /// Read established output evidence for one reactor in this execution.
    ///
    /// This query neither advances the scheduler nor closes admission.
    /// Check the platform signal first because another worker can fail between turns.
    pub fn output_completion(
        &self,
        reactor: ReactorIndex,
        bound: crate::time::ProgressBound,
    ) -> crate::sched::progress::Completion {
        use crate::sched::progress::{Completion, CompletionScope};
        if let Some(error) = self.signal.failure() {
            return Completion::Failed(error);
        }
        self.machine
            .completion(CompletionScope::Reactor(reactor), bound)
    }

    /// Read retained direct-effect evidence for one reactor.
    pub fn direct_effects(&self, reactor: ReactorIndex) -> Result<EffectSummary, ExecutionError> {
        self.machine.direct_effects(reactor)
    }

    /// Return the number of reported callback invocations.
    pub fn executed_invocations(&self) -> u64 {
        self.machine.executed_invocations()
    }

    /// Borrow the execution clock for deterministic advancement between turns.
    pub fn clock_mut(&mut self) -> &mut C {
        self.driver.clock_mut()
    }

    /// Borrow concrete callback bindings for observation between execution turns.
    pub fn bindings(&self) -> &B {
        &self.bindings
    }

    /// Borrow the route publisher between turns to authorize or inspect publication.
    pub fn publisher_mut(&mut self) -> &mut B::Publisher
    where
        B: crate::sched::routes::PublisherBinding,
    {
        self.bindings.publisher_mut()
    }

    /// Cancels an input reservation and latches any cancellation failure.
    fn cancel_native(&mut self, reservation: Reservation) -> Option<AdmissionError> {
        let cause = self.gate.cancel(reservation).err();
        if let Some(cause) = cause {
            self.signal.latch(match cause {
                AdmissionError::GenerationExhausted => ExecutionError::GenerationExhausted,
                _ => ExecutionError::Invocation,
            });
        }
        cause
    }

    /// Reserve a native destination before sampling time or accepting payload ownership.
    ///
    /// Rejection returns the original value after cancellation and payload recovery.
    pub fn submit<const ACTION: u32>(
        &mut self,
        value: <B as InputBinding<ACTION>>::Value,
    ) -> Result<(), InputRejection<<B as InputBinding<ACTION>>::Value>>
    where
        B: InputBinding<ACTION>,
    {
        let result = self.submit_native::<ACTION>(value);
        #[cfg(feature = "diagnostics")]
        if let Err(error) = &result {
            self.machine
                .diagnostic_scope()
                .reject(ActionIndex::new(ACTION), error.cause);
        }
        result
    }

    /// Complete reservation, clock capture and payload recovery before reporting rejection.
    fn submit_native<const ACTION: u32>(
        &mut self,
        value: <B as InputBinding<ACTION>>::Value,
    ) -> Result<(), InputRejection<<B as InputBinding<ACTION>>::Value>>
    where
        B: InputBinding<ACTION>,
    {
        let action = ActionIndex::new(ACTION);
        let reservation = match self.gate.reserve(action) {
            Ok(reservation) => reservation,
            Err(cause) => {
                return Err(InputRejection {
                    cause: InputError::Admission(cause),
                    value,
                });
            }
        };
        let capture = match self.driver.clock_mut().sample() {
            Ok(sample) => sample,
            Err(cause) => {
                let cause = self
                    .cancel_native(reservation)
                    .map_or(InputError::Clock(cause), InputError::Admission);
                return Err(InputRejection { cause, value });
            }
        };
        let payload = match <B as InputBinding<ACTION>>::insert_input(&mut self.bindings, value) {
            Ok(payload) => payload,
            Err((cause, value)) => {
                let cause = self
                    .cancel_native(reservation)
                    .map_or(InputError::Payload(cause), InputError::Admission);
                return Err(InputRejection { cause, value });
            }
        };
        match self.gate.publish(
            reservation,
            NativeInput {
                action,
                capture,
                payload,
            },
        ) {
            Ok(()) => {
                self.signal.publish();
                Ok(())
            }
            Err((cause, record)) => {
                let cause = self.cancel_native(reservation).unwrap_or(cause);
                let value =
                    <B as InputBinding<ACTION>>::take_input(&mut self.bindings, record.payload);
                Err(InputRejection {
                    cause: InputError::Admission(cause),
                    value,
                })
            }
        }
    }
}

impl<S, C, F, G, B, X> Application for ApplicationInstance<'_, S, C, F, G, B, X>
where
    S: SchedulerStorage,
    C: Clock,
    F: FailureSignal,
    G: AdmissionGate,
    B: Bindings<()>,
    X: ExecutionPolicy<C>,
{
    type Clock = C;
    type Signal = F;
    fn diagnostic_scope(&self) -> crate::diagnostics::Scope<'_> {
        self.machine.diagnostic_scope()
    }

    /// Advance one bounded production-driver turn without blocking.
    fn step(&mut self) -> Result<DriverStep, ExecutionError> {
        self.advance(None)
    }

    /// Request graceful shutdown or abort through the scheduler lifecycle.
    fn stop(&mut self, request: StopRequest) -> Result<(), ExecutionError> {
        self.machine.request_stop(request)
    }

    /// Borrow the clock that supplies this execution's timing evidence.
    fn clock(&self) -> &C {
        self.driver.clock()
    }

    /// Borrow retained failure and wake evidence independently of scheduler turns.
    fn signal(&self) -> &F {
        &self.signal
    }
}

impl<S, C, F, G, B, X> Enclave for ApplicationInstance<'static, S, C, F, G, B, X>
where
    S: SchedulerStorage,
    C: Clock,
    F: FailureSignal,
    G: AdmissionGate,
    B: Bindings<()>,
    X: ExecutionPolicy<C>,
{
    fn enclave(&self) -> EnclaveId<'static> {
        self.machine.image().enclave().enclave_id()
    }

    fn epoch(&self) -> ExecutionEpoch {
        self.machine.profile().epoch
    }

    fn delegate_lifecycle(&mut self) {
        self.machine.delegate_lifecycle();
    }

    fn take_authored_stop(&mut self) -> Option<StopRequest> {
        self.machine.take_authored_stop()
    }

    fn safe_stop_tag(&mut self) -> Result<Tag, ExecutionError> {
        if self.machine.profile().physical_mapping {
            self.driver.refresh_clock(&mut self.machine)?;
        }
        self.machine.safe_stop_tag(&mut self.gate)
    }

    fn install_stop_tag(&mut self, tag: Tag, idle: bool) -> Result<(), ExecutionError> {
        self.machine.install_stop_tag(&mut self.gate, tag, idle)
    }

    fn idle_evidence(&mut self) -> Option<u64> {
        self.machine.idle_evidence(&mut self.gate)
    }

    fn yield_after_tag(&mut self) {
        self.machine.yield_after_tag();
    }

    fn retired_tag(&mut self) -> Option<(Tag, Option<Tag>)> {
        self.machine.retired_tag(&mut self.gate)
    }
}

impl<S, C, F, G, B, X> IngressEnclave for ApplicationInstance<'static, S, C, F, G, B, X>
where
    S: SchedulerStorage,
    C: Clock,
    F: FailureSignal,
    G: IngressGate,
    B: Bindings<()> + IngressBinding<G::Value>,
    X: ExecutionPolicy<C>,
{
    fn step_with_ingress(&mut self) -> Result<DriverStep, ExecutionError> {
        let observed = self.signal.token();
        if let Err(error) = self.gate.receive(&self.signal) {
            self.machine.fail(error);
            self.signal.latch(error);
            #[cfg(feature = "diagnostics")]
            self.machine.record_step(&Err(error));
            return Err(error);
        }
        if self.machine.can_transfer_ingress() {
            let transfer = (|| {
                if let Some(claim) =
                    crate::execution::ingress::Claim::take(&mut self.gate, &self.signal)?
                {
                    claim.transfer(&mut self.machine, &mut self.bindings)?;
                }
                Ok::<_, ExecutionError>(())
            })();
            if let Err(error) = transfer {
                self.machine.fail(error);
                self.signal.latch(error);
                #[cfg(feature = "diagnostics")]
                self.machine.record_step(&Err(error));
                return Err(error);
            }
        }
        self.advance(Some(observed))
    }
}

#[cfg(feature = "hosted-storage")]
impl<'i, S, C: Clock, F: FailureSignal, B, X: ExecutionPolicy<C>>
    ApplicationInstance<'i, S, C, F, crate::sched::admission::LiveGate<'i>, B, X>
where
    S: SchedulerStorage,
    B: crate::execution::input::LiveInputBinding,
{
    /// Register the external producers before the first turn.
    pub fn register_producers(&mut self) -> Result<(), ExecutionError> {
        self.machine.register_producers()
    }

    /// Allow idle shutdown after the last external producer exits.
    pub fn retire_producers(&mut self) {
        self.machine.retire_producers()
    }

    /// Reject new inbox work after failure or the final machine commit.
    pub fn stopped(&self) -> bool {
        self.signal.failure().is_some()
            || self.machine.lifecycle() == crate::sched::lifecycle::LifecycleState::Stopped
    }

    /// Inspect the execution policy between turns.
    pub fn policy(&self) -> &X {
        &self.driver
    }

    /// Borrow the live gate, clock and input pool while the runner services its inbox.
    pub fn with_input<R>(
        &mut self,
        service: impl FnOnce(
            &mut crate::sched::admission::LiveGate<'i>,
            &C,
            &mut crate::storage::PayloadPool<B::Value, B::Rows>,
        ) -> R,
    ) -> R {
        service(
            &mut self.gate,
            self.driver.clock(),
            self.bindings.input_pool(),
        )
    }
}
