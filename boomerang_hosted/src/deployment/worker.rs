//! One native thread for one Enclave's prepared application and shared participant.
//!
//! The runner's retained recipe calls [`run`] on the assigned worker thread.
//! That worker prepares application storage, wraps admission with `SharedGate`, and constructs additional binding resources.
//! All workers finish preparation before any authored state factory executes.
//! The factory receives `FactoryContext` so it can bind prepared peer destinations.
//! All factories finish before any reaction executes.
//! Preparation also installs the sole native inbox receiver in the application's ingress adapter.
//! External producer exports retain senders and canonical reservation access, but no receiver.
//! Each application turn receives at most one queued native value before ordinary ingress transfer and driver work.
//! Peer route values retain their direct canonical staging path.
//!
//! # Callback supervision
//!
//! [`SupervisedBindings`] wraps the definition's existing callback bindings during application initialization.
//! It tracks callback phases in worker-local storage and catches supported unwinding panics.
//! Optional supervision publishes atomic deadline records without acquiring lifecycle control.
//! A returned callback failure reaches shared first-failure selection before journal access.
//! Journal-access failure still preserves the callback's actual or unknown external-effect outcome.
//! The wrapper forwards ingress, route publication, payload release, and driver release through the original binding.
//!
//! # Execution and cleanup
//!
//! The shared `Participant` applies deployment commands around bounded application turns.
//! [`drive`] performs native waits only after inspecting the participant's retained wait registration.
//! Physical deadlines come from the application's native clock.
//! A retained signal interrupts those waits after input, stop, progress, or failure publication.
//!
//! Before application destruction, the worker copies available effect summaries into native diagnostic records.
//! Ordinary driver turns keep those summaries solely in the canonical machine.
//! Cleanup reports completed destruction separately from the worker's final phase.
//! The execution owner later verifies actual thread exit through `JoinHandle::join`.
//! Callbacks, clock reads, waits, and payload destruction execute outside lifecycle and admission locks.

use super::{
    control::{Control, Message, WorkerControl},
    destinations::Destinations,
    input::FactoryContext,
    report::{FailureCause, HostedFailure, WorkerPhase},
    setup::BindingSetup,
    supervision::WorkerActivity,
};
use crate::{ingress::inbox::Inbox, HostedSignal, InputSender, NativeClock, SharedGate};
use boomerang_runtime::{
    error::{ExecutionError, SetupError},
    execution::{
        application::{Application, ApplicationDefinition, DefinedInstance, DefinedResources},
        deployment::Participant,
        driver::{Bindings, CallbackAccess, CallbackResult, DriverStep, ExecutionPolicy},
        failure::{FailureSignal, WaitRegistration},
        ingress::{IngressBinding, IngressGate},
        invocation::{CallbackOutcome, Command, CommandEffect},
        timing::Clock,
    },
    sched::{
        effects::{DirectOutcome, EffectPolicy, OutputOutcome},
        lifecycle::DriverRelease,
        machine::{Machine, Terminal},
    },
    storage::{scheduler::SchedulerStorage, PayloadHandle},
    time::ExecutionEpoch,
};
use boomerang_runtime::{
    execution::{driver::BatchCallbackOutcome, invocation::Invocation},
    storage::BatchSlot,
};
use boomerang_runtime_types::image::{
    ActionIndex, EffectContract, EnclaveId, ReactionIndex, RouteIndex,
};
use std::{
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{Arc, OnceLock},
    time::Duration,
};

/// Copies an available string panic payload or supplies a diagnostic for non-string payloads.
pub(crate) fn panic_message(panic: Box<dyn core::any::Any + Send>) -> String {
    if let Some(message) = panic.downcast_ref::<&str>() {
        (*message).into()
    } else if let Some(message) = panic.downcast_ref::<String>() {
        message.clone()
    } else {
        "non-string panic payload".into()
    }
}
/// Executes eligible batches without owning reactor state or the machine.
/// The sequential policy leaves all invocations on the ordinary driver path.
pub(crate) trait Executor<B: Bindings<()>> {
    /// Whether the driver can offer independent tickets to this executor.
    fn enabled(&self) -> bool {
        false
    }

    /// Returns false before any reaction starts if the batch requires sequential execution.
    fn dispatch<'a, S: SchedulerStorage, E: EffectPolicy<Permits = ()>>(
        &mut self,
        _bindings: &mut B,
        _machine: &Machine<'_, S, E>,
        _tickets: impl Iterator<Item = &'a Invocation<()>>,
    ) -> bool {
        false
    }

    /// Takes the actual outcome while retaining the journal for ordered publication.
    fn take_outcome(&mut self, _slot: BatchSlot) -> Option<BatchCallbackOutcome> {
        None
    }

    /// Selects a completed journal after the machine records all outcomes.
    fn select(&mut self, _slot: BatchSlot) {}

    /// Releases outstanding journals on completion or abort.
    fn discard(&mut self, _bindings: &mut B) {}

    /// Adapts the current result through the original binding's payload storage.
    fn result<'a>(&'a mut self, bindings: &'a mut B) -> impl CallbackResult + 'a {
        bindings.result()
    }
}

/// Executes reactions on the Enclave thread without any cross-thread bounds.
pub(super) struct Sequential;
impl<B: Bindings<()>> Executor<B> for Sequential {}

/// Construction-time adaptation of original bindings for native callback and journal-access supervision.
struct SupervisedBindings<'a, B, E> {
    /// Dispatch policy, independent of ingress and payload ownership.
    executor: E,
    /// Definition-supplied binding owner with authored state and concrete payload pools.
    inner: B,
    /// Borrowed worker-local phase tracking with optional atomic deadline publication.
    activity: &'a WorkerActivity<'a>,
    /// Worker signal that submits callback failure to the coordinator before journal access.
    signal: HostedSignal,
    /// Stable identity associated with callback diagnostics and native phase changes.
    enclave: EnclaveId<'static>,
}
impl<T, B: IngressBinding<T>, P> IngressBinding<T> for SupervisedBindings<'_, B, P> {
    fn insert_ingress(
        &mut self,
        action: ActionIndex,
        value: T,
    ) -> Result<PayloadHandle, (ExecutionError, T)> {
        self.inner.insert_ingress(action, value)
    }
    fn insert_route(
        &mut self,
        route: RouteIndex,
        value: T,
    ) -> Result<PayloadHandle, (ExecutionError, T)> {
        self.inner.insert_route(route, value)
    }
}
impl<B: Bindings<()>, P: Executor<B>> SupervisedBindings<'_, B, P> {
    /// Borrows the executor result for the current callback.
    fn pending_result(&mut self) -> impl CallbackResult + '_ {
        self.executor.result(&mut self.inner)
    }

    /// Reports preparation errors and converts panics to platform failures.
    fn supervise_preparation<T>(
        &mut self,
        mut reject: impl FnMut(ExecutionError),
        prepare: impl FnOnce(
            &mut P,
            &mut B,
            &mut dyn FnMut(ExecutionError),
        ) -> Result<T, ExecutionError>,
    ) -> Result<T, ExecutionError> {
        let signal = &self.signal;
        let enclave = self.enclave;
        let mut report = |error| {
            signal.latch_hosted(HostedFailure {
                enclave: Some(enclave),
                operation: WorkerPhase::Callback,
                cause: FailureCause::Runtime(error),
            });
            reject(error);
        };
        match catch_unwind(AssertUnwindSafe(|| {
            prepare(&mut self.executor, &mut self.inner, &mut report)
        })) {
            Ok(result) => result,
            Err(panic) => {
                signal.latch_hosted(HostedFailure {
                    enclave: Some(enclave),
                    operation: WorkerPhase::Callback,
                    cause: FailureCause::Panic(panic_message(panic)),
                });
                Err(ExecutionError::Platform)
            }
        }
    }

    /// Tracks callback activity and retains runtime failures or panic details.
    fn supervise_callback(
        &mut self,
        external_effect: Option<EffectContract>,
        call: impl FnOnce(&mut B, &HostedSignal) -> CallbackOutcome,
    ) -> CallbackOutcome {
        self.activity.enter(WorkerPhase::Callback);
        let result = catch_unwind(AssertUnwindSafe(|| call(&mut self.inner, &self.signal)));
        let outcome = match result {
            Ok(outcome) => {
                let failure = boomerang_runtime::execution::invocation::callback_failure(
                    &outcome,
                    external_effect,
                );
                if let Some(error) = failure {
                    self.signal.latch_hosted(HostedFailure {
                        enclave: Some(self.enclave),
                        operation: WorkerPhase::Callback,
                        cause: FailureCause::Runtime(error),
                    });
                }
                outcome
            }
            Err(panic) => {
                self.signal.latch_hosted(HostedFailure {
                    enclave: Some(self.enclave),
                    operation: WorkerPhase::Callback,
                    cause: FailureCause::Panic(panic_message(panic)),
                });
                CallbackOutcome {
                    effect: OutputOutcome::Direct(DirectOutcome::Unknown),
                    failed: true,
                }
            }
        };
        self.activity.enter(WorkerPhase::Running);
        outcome
    }
}

impl<B: Bindings<()>, P: Executor<B>> Bindings<()> for SupervisedBindings<'_, B, P> {
    fn supports_parallel_batch(&self) -> bool {
        self.executor.enabled()
    }

    fn stage_batch<'a, S: SchedulerStorage, E: EffectPolicy<Permits = ()>>(
        &mut self,
        machine: &Machine<'_, S, E>,
        tickets: impl Iterator<Item = &'a Invocation<()>>,
    ) -> bool
    where
        (): 'a,
    {
        self.activity.enter(WorkerPhase::Callback);
        let result = catch_unwind(AssertUnwindSafe(|| {
            self.executor.dispatch(&mut self.inner, machine, tickets)
        }));
        let staged = match result {
            Ok(staged) => staged,
            Err(panic) => {
                self.signal.latch_hosted(HostedFailure {
                    enclave: Some(self.enclave),
                    operation: WorkerPhase::Callback,
                    cause: FailureCause::Panic(panic_message(panic)),
                });
                false
            }
        };
        self.activity.enter(WorkerPhase::Running);
        staged
    }

    fn take_batch_outcome(&mut self, slot: BatchSlot) -> Option<BatchCallbackOutcome> {
        self.executor.take_outcome(slot)
    }

    fn select_batch_result(&mut self, slot: BatchSlot) {
        self.executor.select(slot);
    }

    fn discard_batch_results(&mut self) {
        self.executor.discard(&mut self.inner);
    }

    fn invoke<S: SchedulerStorage, E: EffectPolicy<Permits = ()>>(
        &mut self,
        selected: ReactionIndex,
        access: CallbackAccess<'_, ()>,
        machine: &Machine<'_, S, E>,
    ) -> CallbackOutcome {
        let external_effect = machine.image().enclave().reactions()[selected].effect_contract();
        self.supervise_callback(external_effect, |inner, _| {
            inner.invoke(selected, access, machine)
        })
    }

    fn stage_result<S: SchedulerStorage, E: EffectPolicy<Permits = ()>>(
        &mut self,
        selected: ReactionIndex,
        access: CallbackAccess<'_, ()>,
        machine: &Machine<'_, S, E>,
        mut reject: impl FnMut(ExecutionError),
    ) -> CallbackOutcome {
        let external_effect = machine.image().enclave().reactions()[selected].effect_contract();
        let enclave = self.enclave;
        self.supervise_callback(external_effect, |inner, signal| {
            inner.stage_result(selected, access, machine, |error| {
                signal.latch_hosted(HostedFailure {
                    enclave: Some(enclave),
                    operation: WorkerPhase::Callback,
                    cause: FailureCause::Runtime(error),
                });
                reject(error);
            })
        })
    }

    fn publish_route<S: SchedulerStorage, E: EffectPolicy<Permits = ()>, C: Clock>(
        &mut self,
        ticket: boomerang_runtime::sched::routes::RoutePublication,
        machine: &Machine<'_, S, E>,
        clock: &mut C,
    ) -> Result<(), ExecutionError> {
        self.inner.publish_route(ticket, machine, clock)
    }
    fn commands(&mut self) -> &mut [Option<Command>] {
        let inner = &mut self.inner;
        match catch_unwind(AssertUnwindSafe(move || {
            // Move the borrow so this one-shot closure can return its journal reference.
            let inner = inner;
            inner.commands()
        })) {
            Ok(commands) => commands,
            Err(panic) => {
                self.signal.latch_hosted(HostedFailure {
                    enclave: Some(self.enclave),
                    operation: WorkerPhase::Running,
                    cause: FailureCause::Panic(panic_message(panic)),
                });
                // The driver still owns the callback outcome for canonical completion.
                // Inaccessible commands remain binding-owned until supervised cleanup.
                &mut []
            }
        }
    }
    fn release(&mut self, payload: PayloadHandle) {
        self.inner.release(payload);
    }
    fn release_driver(&mut self) -> DriverRelease {
        self.inner.release_driver()
    }
    fn result(&mut self) -> impl CallbackResult + '_ {
        self
    }
}
impl<B: Bindings<()>, P: Executor<B>> CallbackResult for &mut SupervisedBindings<'_, B, P> {
    fn preflight(
        &mut self,
        validate: impl FnOnce(
            &mut dyn ExactSizeIterator<Item = CommandEffect>,
        ) -> Result<(), ExecutionError>,
    ) -> Result<(), ExecutionError> {
        match catch_unwind(AssertUnwindSafe(|| {
            self.pending_result().preflight(validate)
        })) {
            Ok(result) => result,
            Err(panic) => {
                self.signal.latch_hosted(HostedFailure {
                    enclave: Some(self.enclave),
                    operation: WorkerPhase::Callback,
                    cause: FailureCause::Panic(panic_message(panic)),
                });
                Err(ExecutionError::Platform)
            }
        }
    }

    fn prepare_into(
        &mut self,
        emit: impl FnMut(Command) -> Result<(), Command>,
        reject: impl FnMut(ExecutionError),
    ) -> Result<bool, ExecutionError> {
        self.supervise_preparation(reject, |executor, inner, reject| {
            executor.result(inner).prepare_into(emit, reject)
        })
    }

    fn prepare(&mut self, reject: impl FnMut(ExecutionError)) -> Result<(), ExecutionError> {
        self.supervise_preparation(reject, |executor, inner, reject| {
            executor.result(inner).prepare(reject)
        })
    }

    fn discard_command(&mut self, remaining: usize) -> Result<(), ExecutionError> {
        self.supervise_preparation(
            |_| {},
            |executor, inner, _| executor.result(inner).discard_command(remaining),
        )
    }

    fn discard(&mut self) {
        if let Err(panic) = catch_unwind(AssertUnwindSafe(|| self.pending_result().discard())) {
            self.signal.latch_hosted(HostedFailure {
                enclave: Some(self.enclave),
                operation: WorkerPhase::Running,
                cause: FailureCause::Panic(panic_message(panic)),
            });
        }
    }
}

/// Shared execution identity and native ownership transferred into one worker's entry function.
pub(super) struct WorkerStart {
    /// Passive evidence requests selected at registration.
    pub output: super::OutputService,
    /// Shared execution identity.
    pub diagnostics: boomerang_runtime::diagnostics::Diagnostics,
    /// Worker-owned duplex endpoint for startup barriers and participant exchanges.
    pub access: WorkerControl,
    /// Local deployment coordinator access and native diagnostics.
    pub control: Arc<Control>,
    /// This worker's retained notification view over the group's shared first failure.
    pub signal: HostedSignal,
    /// Definition-selected Enclave whose resources and authored state this worker constructs.
    pub enclave: EnclaveId<'static>,
    /// Execution epoch shared by the deployment.
    pub epoch: ExecutionEpoch,
    /// Complete immutable destination registry, retained only through binding initialization.
    pub destinations: Arc<Destinations>,
}
/// Inbox sender installed during the worker's preparation phase.
pub(super) type PreparedInput<D> =
    OnceLock<InputSender<SharedGate<<D as ApplicationDefinition>::Gate>>>;

/// Captures worker constructors for deferred launch.
pub(super) fn entry<D, R: 'static, B, X, P>(
    prepare_driver: impl FnOnce(NativeClock, &WorkerStart) -> Result<(X, P), ExecutionError>
        + Send
        + 'static,
    prepare_execution_resources: impl FnOnce() -> Result<DefinedResources<D>, SetupError<'static>>
        + Send
        + 'static,
    binding_setup: BindingSetup<
        impl FnOnce(ExecutionEpoch) -> Result<R, ExecutionError> + Send + 'static,
        impl FnOnce(FactoryContext<'_>, R) -> Result<B, ExecutionError> + Send + 'static,
    >,
) -> impl FnOnce(WorkerStart, NativeClock, &PreparedInput<D>) + Send + 'static
where
    D: ApplicationDefinition,
    D::Gate: IngressGate<Value: Send + 'static> + Send + 'static,
    B: Bindings<()> + IngressBinding<<D::Gate as IngressGate>::Value>,
    X: ExecutionPolicy<NativeClock>,
    P: Executor<B>,
{
    move |start, clock, prepared_input| {
        run::<D, R, B, X, P>(
            start,
            clock,
            prepare_driver,
            prepare_execution_resources,
            binding_setup,
            prepared_input,
        )
    }
}

/// Prepares one application, crosses the two startup barriers, drives its participant, and retains cleanup evidence.
///
/// `prepare_execution_resources` supplies this worker's machine and admission backing.
/// `prepare_driver` builds the selected driver before the preparation barrier.
/// `binding_setup` constructs binding storage before the preparation barrier.
/// Its initializer receives that storage and same-deployment route access after the barrier.
/// The worker publishes its inbox sender through `prepared_input` before the preparation barrier.
/// An outer unwind boundary records failures outside the narrower callback and factory boundaries.
fn run<D, R: 'static, B, X, P>(
    start: WorkerStart,
    clock: NativeClock,
    prepare_driver: impl FnOnce(NativeClock, &WorkerStart) -> Result<(X, P), ExecutionError>,
    prepare_execution_resources: impl FnOnce() -> Result<DefinedResources<D>, SetupError<'static>>,
    binding_setup: BindingSetup<
        impl FnOnce(ExecutionEpoch) -> Result<R, ExecutionError>,
        impl FnOnce(FactoryContext<'_>, R) -> Result<B, ExecutionError>,
    >,
    prepared_input: &PreparedInput<D>,
) where
    D: ApplicationDefinition + 'static,
    D::Gate: IngressGate + Send + 'static,
    <D::Gate as IngressGate>::Value: Send + 'static,
    B: Bindings<()> + IngressBinding<<D::Gate as IngressGate>::Value>,
    X: ExecutionPolicy<NativeClock>,
    P: Executor<B>,
{
    let control = start.control.clone();
    let enclave = start.enclave;
    let epoch = start.epoch;
    let scope = start.diagnostics.scope(enclave.as_str(), epoch);
    let BindingSetup {
        prepare_resources: prepare_binding_resources,
        initialize_bindings,
    } = binding_setup;
    let activity = WorkerActivity::new(&control, enclave);
    let result = catch_unwind(AssertUnwindSafe(|| {
        let prepared = (|| {
            clock
                .deadline(boomerang_runtime::time::ClockSample {
                    epoch,
                    elapsed: Duration::ZERO,
                })
                .map_err(FailureCause::Runtime)?;
            let driver = prepare_driver(clock, &start).map_err(FailureCause::Runtime)?;
            let mut execution_resources = prepare_execution_resources()
                .map_err(|error| FailureCause::Setup(error.to_string()))?
                .with_diagnostics(start.diagnostics)
                .map_gate(|gate| Ok(SharedGate::with_control(gate, Some(control.clone()))))
                .map_err(FailureCause::Runtime)?;
            let binding_resources =
                prepare_binding_resources(epoch).map_err(FailureCause::Runtime)?;
            let monitor = execution_resources.gate_mut().admission_monitor();
            let execution_resources = execution_resources
                .map_gate(|gate| {
                    let (inbox, input) = Inbox::new(gate, start.signal.clone(), scope);
                    prepared_input
                        .set(input)
                        .unwrap_or_else(|_| panic!("destination prepared twice"));
                    Ok(inbox)
                })
                .map_err(FailureCause::Runtime)?;
            Ok::<_, FailureCause>((execution_resources, binding_resources, monitor, driver))
        })();
        let (execution_resources, binding_resources, monitor, (driver, executor)) = match prepared {
            Ok(prepared) => prepared,
            Err(cause) => {
                scope.record(boomerang_runtime::diagnostics::Event::Failure("preflight"));
                control.fail(HostedFailure {
                    enclave: Some(enclave),
                    operation: WorkerPhase::Preflight,
                    cause,
                });
                return;
            }
        };
        let WorkerStart {
            output,
            access,
            destinations,
            signal,
            ..
        } = start;
        if !access.prepared(enclave, monitor) {
            return;
        }
        activity.stage(WorkerPhase::Factory);
        let result = catch_unwind(AssertUnwindSafe(|| {
            execution_resources.initialize_with_driver(driver, signal.clone(), |initialization| {
                let inner = initialize_bindings(
                    FactoryContext {
                        control: control.clone(),
                        enclave,
                        initialization,
                        destinations: &destinations,
                    },
                    binding_resources,
                )?;
                activity.enter(WorkerPhase::Ready);
                Ok(SupervisedBindings {
                    executor,
                    inner,
                    activity: &activity,
                    signal: signal.clone(),
                    enclave,
                })
            })
        }));
        let app = match result {
            Ok(Ok(app)) => app,
            Ok(Err(error)) => {
                control.fail(HostedFailure {
                    enclave: Some(enclave),
                    operation: WorkerPhase::Factory,
                    cause: FailureCause::Runtime(error),
                });
                return;
            }
            Err(panic) => {
                control.fail(HostedFailure {
                    enclave: Some(enclave),
                    operation: WorkerPhase::Factory,
                    cause: FailureCause::Panic(panic_message(panic)),
                });
                return;
            }
        };
        drop(destinations);
        let member = control.member(enclave);
        let ready = access.ready(enclave);
        let mut participant =
            Participant::new(app, member, access).expect("checked worker membership and epoch");
        if ready {
            activity.stage(WorkerPhase::Running);
            let outcome = catch_unwind(AssertUnwindSafe(|| {
                drive::<D, _, X>(&mut participant, &activity, &output)
            }));
            match outcome {
                // The participant reports terminal classification through its typed protocol.
                Ok(Ok(_)) => {}
                Ok(Err(error)) => signal.latch(error),
                Err(panic) => control.fail(HostedFailure {
                    enclave: Some(enclave),
                    operation: WorkerPhase::Running,
                    cause: FailureCause::Panic(panic_message(panic)),
                }),
            }
        }
        #[cfg(feature = "output-observation")]
        drop(output);
        let app = participant.into_application();
        let effects =
            crate::EnclaveReport::collect_effects::<D>(|reactor| app.direct_effects(reactor));
        control.send(Message::Effects(enclave, effects));
        activity.stage(WorkerPhase::Cleanup);
        let cleanup = catch_unwind(AssertUnwindSafe(|| drop(app)));
        let cleanup_complete = match cleanup {
            Ok(()) => true,
            Err(panic) => {
                control.fail(HostedFailure {
                    enclave: Some(enclave),
                    operation: WorkerPhase::Cleanup,
                    cause: FailureCause::Panic(panic_message(panic)),
                });
                false
            }
        };
        activity.enter(WorkerPhase::Running);
        if cleanup_complete {
            control.send(Message::Cleanup(enclave));
        }
    }));
    if let Err(panic) = result {
        let operation = activity.current();
        control.fail(HostedFailure {
            enclave: Some(enclave),
            operation,
            cause: FailureCause::Panic(panic_message(panic)),
        });
    }
    activity.stage(WorkerPhase::Exited);
}
/// Shared participant over the definition's original storage with native gate, signal, clock, and supervised bindings.
type WorkerParticipant<D, B, X> = Participant<
    DefinedInstance<
        D,
        NativeClock,
        HostedSignal,
        Inbox<SharedGate<<D as ApplicationDefinition>::Gate>>,
        B,
        X,
    >,
    WorkerControl,
>;

/// Advances shared participant turns and performs interruptible native waits for retained prerequisites.
/// Driver errors latch the shared failure before later turns drain the failed machine.
fn drive<D, B, X>(
    participant: &mut WorkerParticipant<D, B, X>,
    activity: &WorkerActivity<'_>,
    _output: &super::OutputService,
) -> Result<Terminal, ExecutionError>
where
    D: ApplicationDefinition,
    D::Gate: IngressGate + Send + 'static,
    B: Bindings<()> + IngressBinding<<D::Gate as IngressGate>::Value>,
    X: ExecutionPolicy<NativeClock>,
{
    loop {
        let observed = participant.application().signal().token();
        let step = participant.step();
        let app = participant.application();
        #[cfg(feature = "output-observation")]
        let requested = _output.as_ref().and_then(|service| {
            if step.is_err() {
                return None;
            }
            service.poll(
                matches!(
                    step,
                    Ok(DriverStep::Pending {
                        registration: WaitRegistration::Armed,
                        ..
                    })
                ),
                |owner, bound| {
                    (
                        app.output_completion(owner, bound),
                        app.direct_effects(owner),
                    )
                },
            )
        });
        match step {
            Ok(DriverStep::Continue) => {}
            Ok(DriverStep::Terminal(terminal)) => return Ok(terminal),
            Err(error) => app.signal().latch(error),
            Ok(DriverStep::Pending { wait, registration }) => {
                if registration == WaitRegistration::Ready {
                    continue;
                }
                let deadline = wait
                    .physical_release
                    .map(|release| app.clock().deadline(release))
                    .transpose()?;
                #[cfg(feature = "output-observation")]
                let deadline = requested.into_iter().chain(deadline).min();
                activity.stage(WorkerPhase::Waiting);
                app.diagnostic_scope()
                    .record(boomerang_runtime::diagnostics::Event::Lifecycle(
                        "worker_wait",
                    ));
                app.signal().wait(observed, deadline);
                #[cfg(feature = "output-observation")]
                if requested.is_some_and(|at| at <= std::time::Instant::now()) {
                    app.signal().publish();
                }
                app.diagnostic_scope()
                    .record(boomerang_runtime::diagnostics::Event::Lifecycle(
                        "worker_wake",
                    ));
                activity.stage(WorkerPhase::Running);
            }
        }
    }
}
