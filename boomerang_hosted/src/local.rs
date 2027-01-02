//! Prepare a bounded schedule before the application constructs reactor state.
use crate::{
    dynamic::{LiveJournal, LiveLanes},
    NativeClock, RunOutcome,
};
/// Runs native batches with growable command journals.
type LocalDriver = BatchEngine<NativeClock, (), LiveJournal, LiveLanes>;
use boomerang_runtime::{
    error::ExecutionError,
    execution::{
        application::{
            ApplicationInstance, ApplicationResources, InitializationContext, Steppable,
        },
        driver::{BatchEngine, Bindings, DriverStep, ExecutionPolicy},
        failure::{DeterministicSignal, WaitRegistration},
        input::LiveInputBinding,
        setup::*,
    },
    sched::{admission::LiveGate, lifecycle::StopRequest},
    storage::scheduler::{InlineSchedulerStorage, SchedulerStorage},
    time::ExecutionEpoch,
};
use boomerang_runtime_types::image::LocalScheduleView;

#[cfg(feature = "parallel")]
mod resources;
#[cfg(feature = "parallel")]
pub use resources::{LocalResources, RunOptions};

/// Local application preparation failure.
#[derive(Debug, thiserror::Error)]
pub enum LocalError {
    /// The compiled schedule or binding registry failed validation.
    #[error("invalid local schedule: {0}")]
    Setup(String),
    /// The runtime rejected the requested execution configuration.
    #[error(transparent)]
    Execution(#[from] ExecutionError),
}
/// The runtime owns the live bindings and the borrowed schedule for one native run.
type LocalApplication<'i, S, B> =
    ApplicationInstance<'i, S, NativeClock, DeterministicSignal, LiveGate<'i>, B, LocalDriver>;

/// Reserve native workers and scheduler resources before the first reactor initializer.
pub struct PreparedLocal<'i, S: SchedulerStorage = InlineSchedulerStorage<64, 64>> {
    /// The machine and gate borrow the local schedule.
    resources: ApplicationResources<'i, S, LiveGate<'i>>,
    /// Native batch lanes and their clock.
    driver: LocalDriver,
}
impl<'i> PreparedLocal<'i> {
    /// Validate the schedule and configure graceful shutdown before state initialization.
    pub fn new(
        image: LocalScheduleView<'i>,
        registry: &impl BindingRegistry,
        pacing: Pacing,
        timeout: Option<core::time::Duration>,
    ) -> Result<Self, LocalError> {
        let storage = InlineSchedulerStorage::new(&image)?;
        Self::with_storage(image, registry, pacing, timeout, storage)
    }
}
impl<'i, S: SchedulerStorage> PreparedLocal<'i, S> {
    /// Check all domains before constructing application state.
    pub fn with_storage(
        image: LocalScheduleView<'i>,
        registry: &impl BindingRegistry,
        pacing: Pacing,
        timeout: Option<core::time::Duration>,
        storage: S,
    ) -> Result<Self, LocalError> {
        Self::with_width(image, registry, pacing, timeout, storage, 1)
    }
    /// Reserve live lanes before constructing any reactor state.
    pub fn with_width(
        image: LocalScheduleView<'i>,
        registry: &impl BindingRegistry,
        pacing: Pacing,
        timeout: Option<core::time::Duration>,
        storage: S,
        width: usize,
    ) -> Result<Self, LocalError> {
        let caps = &image.local().capacities;
        if width == 0 || width > caps.active_invocations as usize {
            return Err(ExecutionError::Capacity {
                resource: "live callback width",
            }
            .into());
        }
        let lanes = LiveLanes::new(width, caps.commands_per_invocation as usize)?;
        let epoch = ExecutionEpoch(1);
        let profile = ExecutionProfile {
            epoch,
            pacing,
            physical_mapping: pacing == Pacing::Native,
            allow_execute_late: false,
        };
        let gate = LiveGate::new(image.reborrow(), epoch)?;

        let diagnostics = crate::diagnostics();
        let enclave = image.enclave().enclave_id();
        let prepared = Prepared::new(image, profile, registry, false)
            .inspect_err(|_| {
                diagnostics.emit(
                    enclave.as_str(),
                    epoch,
                    boomerang_runtime::diagnostics::Event::Failure("setup"),
                )
            })
            .map_err(|e| LocalError::Setup(format!("{e:?}")))?;
        let mut resources = ApplicationResources::new(prepared, storage, gate)
            .map_err(|e| LocalError::Setup(format!("{e:?}")))?
            .with_diagnostics(diagnostics);
        resources.stop_when_idle(timeout)?;
        let clock = NativeClock::new().bind(epoch);
        Ok(Self {
            resources,
            driver: BatchEngine::with_lanes(clock, lanes)?,
        })
    }

    /// Share the scheduler origin with native input producers.
    pub fn execution_clock(&self) -> Option<crate::ExecutionClock> {
        (self.resources.profile().pacing == Pacing::Native)
            .then(|| crate::ExecutionClock(self.driver.clock().origin()))
    }

    /// Attach an observer before the first turn.
    pub fn observe(&mut self, observer: boomerang_runtime::telemetry::Observer) {
        self.resources.observe(observer);
    }

    /// Return the epoch for payload storage.
    pub fn epoch(&self) -> ExecutionEpoch {
        self.resources.profile().epoch
    }

    /// Validate the prepared gate before the factory constructs reactor states.
    fn initialize<B: Bindings<()>, E: From<ExecutionError>>(
        self,
        factory: impl FnOnce(&InitializationContext) -> Result<B, E>,
    ) -> Result<LocalApplication<'i, S, B>, E> {
        self.resources.try_initialize(
            self.driver,
            DeterministicSignal::default(),
            factory,
            E::from,
        )
    }

    /// Initialize reactor states after preflight. Run with native input until termination or an unresolved wait.
    pub fn execute_with_inputs<
        B: Bindings<()> + LiveInputBinding<Value = V, Rows = crate::PayloadRows<V>>,
        V,
        E: From<ExecutionError>,
    >(
        self,
        factory: impl FnOnce(&InitializationContext) -> Result<B, E>,
        inbox: crate::LocalInbox<V>,
        actions: Vec<boomerang_runtime_types::image::ActionIndex>,
    ) -> Result<(RunOutcome, B), E> {
        let app = self.initialize(factory)?;
        // Select the wait set once. Ordinary runs do not poll a failure channel.
        #[cfg(feature = "replay")]
        if inbox.watches_failure() {
            return run_with_inputs::<true, _, _, _>(app, inbox, actions).map_err(E::from);
        }
        run_with_inputs::<false, _, _, _>(app, inbox, actions).map_err(E::from)
    }

    /// Drive a schedule with caller-supplied bindings.
    pub fn execute<B: Bindings<()>>(self, bindings: B) -> Result<(RunOutcome, B), ExecutionError> {
        let mut app = self.initialize(|_| Ok::<_, ExecutionError>(bindings))?;
        Ok((crate::run(&mut app)?, app.into_bindings()))
    }
}

/// Drive a runtime-compiled application with interruptible physical waits.
/// The inbox drops before the application on failure so producers can exit during cleanup.
fn run_with_inputs<
    const WATCH: bool,
    S: SchedulerStorage,
    B: Bindings<()> + LiveInputBinding<Value = V, Rows = crate::PayloadRows<V>>,
    V,
>(
    mut app: LocalApplication<'_, S, B>,
    mut inbox: crate::LocalInbox<V>,
    actions: Vec<boomerang_runtime_types::image::ActionIndex>,
) -> Result<(RunOutcome, B), ExecutionError> {
    let mut open = !actions.is_empty() || inbox.has_control();
    #[cfg(feature = "output-observation")]
    let observed = inbox.output.is_some();
    #[cfg(not(feature = "output-observation"))]
    let observed = false;
    if !open && !observed && !WATCH {
        return Ok((crate::run(&mut app)?, app.into_bindings()));
    }
    #[cfg(feature = "output-observation")]
    if let Some((service, _)) = &inbox.output {
        service.start(app.clock().origin());
    }
    let scope = app.platform_scope();
    if open {
        app.register_producers()?;
        app.with_input(|gate, clock, pool| inbox.start(actions, gate, clock, pool, scope))?;
    }
    let mut wait = None;
    macro_rules! background {
        ($signal:expr) => {{
            let Some(ack) = $signal else {
                return Err(ExecutionError::Invocation);
            };
            if !app.stopped() {
                inbox.close_admission();
                if open {
                    open = false;
                    app.retire_producers();
                }
                app.stop(StopRequest::Graceful {
                    delay: std::time::Duration::ZERO,
                })?;
                ack.store(true, std::sync::atomic::Ordering::Release);
            }
        }};
    }
    loop {
        // The final commit precedes the terminal driver turn.
        if app.stopped() {
            open = false;
        }
        if open && app.policy().accepts_input() {
            use crate::ingress::InboxStatus;
            match app.with_input(|gate, clock, pool| {
                inbox.service::<WATCH>(gate, clock, pool, wait.take(), scope)
            }) {
                InboxStatus::Open => {}
                InboxStatus::Storage(ack) => background!(Some(ack)),
                InboxStatus::Failed => return Err(ExecutionError::Invocation),
                InboxStatus::Stop => app.stop(StopRequest::Graceful {
                    delay: std::time::Duration::ZERO,
                })?,
                InboxStatus::Closed => {
                    open = false;
                    app.retire_producers();
                }
            }
        } else if WATCH {
            if let Ok(signal) = inbox.failure_wake().try_recv() {
                background!(signal);
            }
        }
        #[cfg(feature = "replay")]
        if WATCH && !app.stopped() && inbox.refill.as_ref().is_some_and(|ready| !ready()) {
            return Err(ExecutionError::Invocation);
        }
        let step = app.step().inspect_err(|_error| {
            #[cfg(feature = "output-observation")]
            if let Some((service, _)) = &inbox.output {
                service.close(crate::ObserveError::Failed(*_error));
            }
        })?;
        #[cfg(feature = "output-observation")]
        let requested = inbox.output.as_ref().and_then(|(service, _)| {
            service.poll(
                matches!(
                    step,
                    DriverStep::Pending {
                        registration: WaitRegistration::Armed,
                        ..
                    }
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
            DriverStep::Terminal(t) => return Ok((RunOutcome::Terminal(t), app.into_bindings())),
            DriverStep::Continue => {}
            DriverStep::Pending {
                registration: WaitRegistration::Ready,
                ..
            } => continue,
            DriverStep::Pending {
                wait: w,
                registration,
            } => {
                if open
                    && app.policy().accepts_input()
                    && !w.effects
                    && !w.routes
                    && !w.capacity
                    && !w.lifecycle
                {
                    let deadline = w
                        .physical_release
                        .map(|release| app.clock().deadline(release))
                        .transpose()?;
                    #[cfg(feature = "output-observation")]
                    let deadline = requested.into_iter().chain(deadline).min();
                    #[cfg(feature = "output-observation")]
                    if observed {
                        use boomerang_runtime::execution::failure::FailureSignal;
                        app.signal().publish();
                    }
                    wait = Some(deadline);
                } else if let Some(release) = crate::runner::physical_release(&w) {
                    // A timer can outlive the last input producer.
                    #[cfg(feature = "output-observation")]
                    if let Some((_, wake)) = &inbox.output {
                        let deadline = app.clock().deadline(release)?;
                        let end = requested.map_or(deadline, |at| at.min(deadline));
                        if WATCH {
                            crossbeam_channel::select_biased! {
                                recv(inbox.failure_wake()) -> signal => background!(signal.unwrap_or_default()),
                                recv(wake) -> _ => {},
                                default(end.saturating_duration_since(std::time::Instant::now())) => {}
                            }
                        } else {
                            let _ = wake.recv_deadline(end);
                        }
                        use boomerang_runtime::execution::failure::FailureSignal;
                        app.signal().publish();
                        continue;
                    }
                    if WATCH {
                        let deadline = app.clock().deadline(release)?;
                        if let Ok(signal) = inbox.failure_wake().recv_deadline(deadline) {
                            background!(signal);
                        }
                        continue;
                    }
                    app.clock().wait_in(release, scope)?;
                } else {
                    return Ok((
                        RunOutcome::Pending {
                            wait: w,
                            registration,
                        },
                        app.into_bindings(),
                    ));
                }
            }
        }
    }
}
