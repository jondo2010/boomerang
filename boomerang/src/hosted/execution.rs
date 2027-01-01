//! Translate resolved capabilities into scheduler commands on the hosted caller thread.
//!
//! The adapter maps compiled indices to reactor state and payload storage.
//! The runtime checks command capacity before publication.
//! After termination, [`Run`] retains the reactor states and the identity needed to validate instance handles.

use super::*;
use crate::binding::{BoundCommands, FrameStorage, Parameter};
#[cfg(feature = "replay")]
use anyhow::Context;
use boomerang_hosted::{
    CaptureBinding, CommandRows, LocalStorage, PayloadRows, PreparedLocal, RunOutcome,
};
#[cfg(feature = "replay")]
use boomerang_replay::Recorder;
#[cfg(feature = "replay")]
use boomerang_runtime::error::ExecutionError;
use boomerang_runtime::execution::context::materialize_commands;
use boomerang_runtime::{
    execution::{
        driver::{BatchCallbackOutcome, Bindings, CallbackAccess},
        invocation::*,
        setup::*,
    },
    sched::{effects::*, machine::*},
    storage::{scheduler::*, BatchSlot, PayloadHandle, PayloadPool},
};
use bumpalo::{collections::Vec as BumpVec, Bump};
use tinymap::{HeapSealedTinyMap, HeapTinyMapBuilder, TinyMap};

/// Maps runtime binding slots to validated symbol categories.
struct Registry(Vec<BindingKind>);
impl BindingRegistry for Registry {
    fn kind(&self, s: BindingSlotIndex) -> Option<BindingKind> {
        self.0.get(s.as_u32() as usize).copied()
    }
}
/// Binds a callback to its state and resource indices.
struct Call<'a> {
    /// Index of the owning reactor state.
    instance: usize,
    /// Position in the verified implementation.
    method: MethodIndex,
    /// Whether this callback declares a direct effect.
    effect: bool,
    /// Dense argument layout borrowed from the compiled image.
    parameters: HeapSealedTinyMap<ArgumentIndex, Parameter<'a, Vec<(&'a str, PortIndex)>>>,
    /// Total number of bank members across this signature.
    members: usize,
}

/// Owns the hosted bindings and reusable storage for one run.
struct Execution<'a, V, C> {
    /// Zero-sized for runs without active streams.
    capture: C,
    /// Mode names resolved once against the compiled image.
    #[cfg(feature = "persistence")]
    modes: BTreeMap<ModeIndex, (PortIndex, String)>,
    /// Returns the original reaction error to the runner.
    callback_error: &'a mut Option<Error>,
    /// Records any publication to an output already present at its tag.
    overwrote_present_output: bool,
    /// Executes independent callbacks within a batch.
    workers: boomerang_hosted::ParallelWorkers,
    /// Batch-local borrows of reactor states and worker jobs.
    batch: Bump,
    /// Private staging space for concurrent callbacks.
    lanes: Vec<Lane<V>>,
    /// Reactor instances in dispatch order.
    states: Vec<Callback>,
    /// Callback bindings in compiled dispatch order.
    calls: &'a TinyMap<ReactionIndex, Call<'a>>,
    /// Owns values behind runtime payload handles.
    pool: PayloadPool<V, PayloadRows<V>>,
    /// Current command report for the scheduler.
    commands: Vec<Option<Command>>,
    /// Maximum number of commands a callback can submit.
    limit: usize,
}
impl<V, C> boomerang_runtime::execution::input::LiveInputBinding for Execution<'_, V, C> {
    type Value = V;
    type Rows = PayloadRows<V>;
    fn input_pool(&mut self) -> &mut PayloadPool<V, Self::Rows> {
        &mut self.pool
    }
}
/// Isolates one callback report until the scheduler consumes it.
struct Lane<V> {
    /// Reuse the allocation, never the references stored by the previous invocation.
    arena: Bump,
    /// Failure from the authored method.
    error: Option<Error>,
    /// Direct effect retained even when the callback fails.
    effect: OutputOutcome,
    /// Associates this report with its batch invocation.
    slot: Option<BatchSlot>,
    /// Completion status for the assigned slot.
    outcome: Option<BatchCallbackOutcome>,
    /// Provisional commands that still own their payloads.
    pending: CommandRows<V>,
    /// Runtime commands after payload transfer to the pool.
    commands: Vec<Option<Command>>,
}

/// Borrows the state, inputs and report space for one callback.
struct Job<'a, V> {
    /// Identity for parallel workers. The driver traces sequential callbacks.
    trace: boomerang_runtime::diagnostics::Callback<'a>,
    /// Resolved method and resource paths.
    call: &'a Call<'a>,
    /// Exclusive access to the reactor during dispatch.
    state: &'a mut Callback,
    /// Immutable scheduler tables shared by all workers in the batch.
    inputs: CallbackInputs<'a>,
    /// The driver retains the payloads until all callbacks return.
    pool: &'a PayloadPool<V, PayloadRows<V>>,
    /// Logical time of this invocation.
    tag: crate::Tag,
    /// Permitted mode effect for this invocation.
    mode: Option<ModeEffectImage>,
    /// Exclusive staging space for the callback report.
    lane: &'a mut Lane<V>,
}

impl<'a, V: PayloadSet> Job<'a, V> {
    /// Invoke the selected method before returning its commands to the driver.
    fn run(&mut self, limit: usize) -> ReactionResult {
        self.lane.effect = OutputOutcome::NotReported;
        let (report, result) = self
            .invoke(limit)
            .unwrap_or_else(|error| (OutputOutcome::NotReported, Err(error)));
        self.lane.effect = report;
        self.lane.error = result.err();
        // Keep the report even on failure. A device can commit before the callback fails.
        if !self.call.effect && !matches!(self.lane.effect, OutputOutcome::NotReported) {
            return Err("undeclared direct effect");
        }
        result
    }

    /// End all frame borrows before the lane publishes its result.
    fn invoke(&mut self, limit: usize) -> Result<(OutputOutcome, ReactionResult), Error> {
        self.lane.arena.reset();
        let parameters = self.call.parameters.as_ref();
        let sink = BoundCommands {
            parameters,
            writer: self.lane.pending.writer(limit, self.mode),
        };
        let storage = FrameStorage {
            slots: self
                .lane
                .arena
                .try_alloc_slice_fill_with(parameters.len(), |_| Slot::EMPTY)
                .map_err(|_| "callback argument capacity")?,
            members: self
                .lane
                .arena
                .try_alloc_slice_fill_with(self.call.members, |_| Member::EMPTY)
                .map_err(|_| "callback member capacity")?,
        };
        let frame = storage
            .project(self.inputs, self.pool, self.tag, &sink)
            .ok_or("invalid callback input")?;
        Ok(frame.finish(self.state.call(self.call.method, &frame)))
    }
}

/// Allocate once during setup. A capacity error must never trigger heap growth on a worker.
fn scratch(bytes: usize) -> Result<Bump> {
    let arena =
        Bump::try_with_capacity(bytes).map_err(|_| anyhow::anyhow!("callback storage capacity"))?;
    arena.set_allocation_limit(Some(0));
    Ok(arena)
}

impl<V: PayloadSet> Lane<V> {
    /// Reserves space for provisional and runtime commands.
    fn new(initial: usize, frame_bytes: usize) -> Result<Self> {
        let arena = scratch(frame_bytes)?;
        let pending = CommandRows::new(initial)?;
        let mut commands = Vec::new();

        commands.try_reserve(initial)?;
        Ok(Self {
            arena,
            effect: OutputOutcome::NotReported,
            error: None,
            slot: None,
            outcome: None,
            pending,
            commands,
        })
    }
    /// Transfers staged payloads to the pool and detects repeated output writes.
    fn materialize<S: SchedulerStorage, E: EffectPolicy<Permits = ()>>(
        &mut self,
        pool: &mut PayloadPool<V, PayloadRows<V>>,
        machine: &Machine<'_, S, E>,
        overwrote: &mut bool,
    ) -> CallbackOutcome {
        self.commands.clear();
        let rows = self.pending.commands();
        if self.commands.try_reserve(rows.len()).is_err() {
            return CallbackOutcome::INVALID_CALLBACK;
        }
        self.commands.resize_with(rows.len(), || None);
        materialize_commands(rows, pool, &mut self.commands, |port| {
            *overwrote |= machine.port_value(port).is_some()
        })
    }
}

impl<V: PayloadSet + Send + Sync, C: CaptureBinding> Bindings<()> for Execution<'_, V, C> {
    const CAPTURE: bool = C::ENABLED;
    const VERIFY: bool = C::VERIFY;
    const EXTERNAL_CUTOFF: bool = C::EXTERNAL_CUTOFF;
    #[cfg(feature = "replay")]
    fn verification_limit(&self) -> core::ops::Bound<Tag> {
        self.capture.verification_limit()
    }
    #[cfg(feature = "replay")]
    fn verify(
        &mut self,
        point: Verification,
    ) -> Result<core::ops::ControlFlow<()>, ExecutionError> {
        self.capture.verify(point)
    }
    fn guard(&self) -> Option<Tag> {
        self.capture.guard()
    }
    #[cfg(feature = "replay")]
    fn accepted<S: SchedulerStorage, E: EffectPolicy<Permits = ()>>(
        &mut self,
        event: Accepted,
        machine: &Machine<'_, S, E>,
    ) -> Result<(), ExecutionError> {
        #[cfg(feature = "persistence")]
        if let Accepted::Mode(mode, tag) = event {
            if let Some((slot, name)) = self.modes.get(&mode) {
                return self
                    .capture
                    .accepted(Accepted::Port(*slot, tag), |_| Ok(name));
            }
            return Ok(());
        }
        self.capture
            .accepted(event, |port| {
                let handle = machine.port_value(port).ok_or(ExecutionError::Invocation)?;
                Ok(self.pool.get(handle)?.borrow())
            })
            .inspect_err(|_| {
                self.callback_error
                    .get_or_insert("failed to record accepted port value");
            })
    }

    fn supports_parallel_batch(&self) -> bool {
        self.lanes.len() > 1
    }
    fn stage_batch<'a, S: SchedulerStorage, E: EffectPolicy<Permits = ()>>(
        &mut self,
        machine: &Machine<'_, S, E>,
        tickets: impl Iterator<Item = &'a Invocation<()>>,
    ) -> bool {
        self.discard_batch_results();
        self.batch.reset();
        let mut jobs = BumpVec::new_in(&self.batch);
        if jobs.try_reserve_exact(self.lanes.len()).is_err() {
            return false;
        }
        let Ok(states) = self
            .batch
            .try_alloc_slice_fill_iter(self.states.iter_mut().map(Some))
        else {
            return false;
        };
        let inputs = machine.callback_inputs();
        for (ticket, lane) in tickets.zip(self.lanes.iter_mut()) {
            let id = ticket.reaction();
            let call = &self.calls[id];
            let Some(state) = states[call.instance].take() else {
                return false;
            };
            lane.slot = Some(ticket.slot());
            lane.effect = OutputOutcome::NotReported;
            jobs.push(Job {
                trace: machine.trace_ticket(ticket),
                call,
                state,
                inputs,
                pool: &self.pool,
                tag: ticket.tag(),
                mode: machine.image().enclave().reactions()[id].mode_effect(),
                lane,
            });
        }
        let count = jobs.len();
        if count < 2 {
            return false;
        }
        use std::sync::atomic::{AtomicBool, Ordering};
        let failed = AtomicBool::new(false);
        let limit = self.limit;
        self.workers.dispatch(&mut jobs, |job| {
            let actual = if failed.load(Ordering::Acquire) {
                ActualInvocation::Skipped
            } else {
                job.trace.record("enter");
                if matches!(
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job.run(limit))),
                    Ok(Ok(()))
                ) {
                    job.trace.record("return");
                    ActualInvocation::Body
                } else {
                    job.trace.record("failed");
                    failed.store(true, Ordering::Release);
                    ActualInvocation::Failed
                }
            };
            job.lane.outcome = Some(BatchCallbackOutcome {
                actual,
                effect: job.lane.effect,
            });
        });
        true
    }
    fn take_batch_outcome(&mut self, slot: BatchSlot) -> Option<BatchCallbackOutcome> {
        let lane = self.lanes.iter_mut().find(|lane| lane.slot == Some(slot))?;
        // Consume errors in publication order, independent of worker completion order.
        if let Some(error) = lane.error.take() {
            self.callback_error.get_or_insert(error);
        }
        lane.outcome.take()
    }
    fn materialize_batch_result<S: SchedulerStorage, E: EffectPolicy<Permits = ()>>(
        &mut self,
        slot: BatchSlot,
        machine: &Machine<'_, S, E>,
    ) -> Result<(), boomerang_runtime::error::ExecutionError> {
        let lane = self
            .lanes
            .iter_mut()
            .find(|lane| lane.slot == Some(slot))
            .expect("reported slot");
        if lane
            .materialize(&mut self.pool, machine, &mut self.overwrote_present_output)
            .failed
        {
            return Err(boomerang_runtime::error::ExecutionError::Capacity {
                resource: "runtime-compiled batch journal",
            });
        }
        self.commands.clear();
        std::mem::swap(&mut self.commands, &mut lane.commands);
        Ok(())
    }
    fn discard_batch_results(&mut self) {
        for lane in &mut self.lanes {
            lane.slot = None;
            lane.outcome = None;
            lane.pending.clear();
            for command in lane.commands.drain(..).flatten() {
                if let Command::Schedule {
                    payload: Some(value),
                    ..
                }
                | Command::SetPort { payload: value, .. } = command
                {
                    let _ = self.pool.take(value);
                }
            }
        }
    }
    fn invoke<S: SchedulerStorage, E: EffectPolicy<Permits = ()>>(
        &mut self,
        id: ReactionIndex,
        access: CallbackAccess<'_, ()>,
        machine: &Machine<'_, S, E>,
    ) -> CallbackOutcome {
        let call = &self.calls[id];
        let lane = &mut self.lanes[0];
        let mut job = Job {
            trace: Default::default(),
            call,
            state: &mut self.states[call.instance],
            inputs: machine.callback_inputs(),
            pool: &self.pool,
            tag: access.tag(),
            mode: machine.image().enclave().reactions()[id].mode_effect(),
            lane,
        };
        if !matches!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job.run(self.limit))),
            Ok(Ok(()))
        ) {
            if let Some(error) = job.lane.error.take() {
                self.callback_error.get_or_insert(error);
            }
            return CallbackOutcome {
                failed: true,
                effect: job.lane.effect,
            };
        }
        let mut outcome =
            lane.materialize(&mut self.pool, machine, &mut self.overwrote_present_output);
        outcome.effect = lane.effect;
        std::mem::swap(&mut lane.commands, &mut self.commands);
        outcome
    }
    fn commands(&mut self) -> &mut [Option<Command>] {
        &mut self.commands
    }
    fn release(&mut self, p: PayloadHandle) {
        self.pool
            .release(p)
            .expect("scheduler released an invalid payload");
    }
}

/// Validate the entire export set and schedule before invoking the first factory.
pub fn run<V: PayloadSet + Send + Sync>(
    program: &LocalProgram,
    exports: BTreeMap<String, TypedExport<V>>,
    pacing: Pacing,
) -> Result<Terminal> {
    Ok(run_with_timeout(program, exports, pacing, None)?.terminal)
}

/// Terminal outcome and retained reactor states in stable instance order.
pub struct Run {
    /// Accepted recorded inputs through shutdown.
    #[cfg(feature = "replay")]
    deliveries: Option<Box<crate::DeliveryReport>>,
    /// Final outcome of streaming capture.
    #[cfg(feature = "persistence")]
    streaming: Option<Box<crate::RecordingReport>>,
    /// Online verification evidence for isolated playback.
    #[cfg(feature = "replay")]
    pub(crate) report: Option<Box<crate::ReplayReport>>,
    /// Histories and completion evidence when this run recorded streams.
    #[cfg(feature = "replay")]
    pub(crate) recording: Option<Box<Recorder>>,
    /// Whether a publication targeted an output already present at its tag.
    pub overwrote_present_output: bool,
    /// Final scheduler status for this execution.
    pub terminal: Terminal,
    /// Validates instance handles before state extraction.
    pub(super) identity: Option<TopologyIdentity>,
    /// Owns final states until callers take them by instance.
    states: BTreeMap<String, Callback>,
}
impl Run {
    /// Counts for a completed input profile replay.
    #[cfg(feature = "replay")]
    pub fn delivery_report(&self) -> Option<&crate::DeliveryReport> {
        self.deliveries.as_deref()
    }

    /// Return streaming storage statistics without retaining payloads.
    #[cfg(feature = "persistence")]
    pub fn recording_report(&self) -> Option<&crate::RecordingReport> {
        self.streaming.as_deref()
    }
    /// Inspect isolated replay outcomes independently of candidate capture.
    #[cfg(feature = "replay")]
    pub fn replay_report(&self) -> Option<&crate::ReplayReport> {
        self.report.as_deref()
    }

    /// Extract sealed evidence from a run that activated recording.
    #[cfg(feature = "replay")]
    pub fn into_recording(self) -> Result<crate::Recording> {
        #[cfg(feature = "persistence")]
        ensure!(
            self.streaming.is_none(),
            "streaming retained no history; use recording_report()"
        );
        self.recording
            .context("execution did not select recording")?
            .seal()
    }

    /// Take a final state once. A foreign handle or wrong type leaves the state intact.
    pub fn take_state<I: ReactorImplementation>(
        &mut self,
        instance: &Instance<impl Sized>,
    ) -> Option<I> {
        if !self.identity.as_ref()?.owns(instance) {
            return None;
        }
        let key = instance.id().to_string();
        self.states.get(&key)?.state().downcast_ref::<I>()?;
        self.states
            .remove(&key)?
            .into_state()
            .downcast::<I>()
            .ok()
            .map(|v| *v)
    }
    /// Borrow the final state at an instance path such as `main/sink`.
    /// Return `None` for an unknown path, a different implementation type or a state that the caller already took.
    pub fn state<I: ReactorImplementation>(&self, name: &str) -> Option<&I> {
        self.states
            .get(&ReactorDeclaration::instance_id(name).ok()?.to_string())?
            .state()
            .downcast_ref()
    }
}
/// Request graceful shutdown at the given interval from startup.
/// The scheduler owns the ordering of events at the stop boundary.
pub fn run_with_timeout<V: PayloadSet + Send + Sync>(
    program: &LocalProgram,
    exports: BTreeMap<String, TypedExport<V>>,
    pacing: Pacing,
    timeout: Option<core::time::Duration>,
) -> Result<Run> {
    run_limited(
        program,
        exports,
        RunOptions {
            pacing,
            timeout,
            ..Default::default()
        },
        Default::default(),
    )
}
/// Connects physical input producers and telemetry to one run.
pub(crate) struct Inputs<V> {
    /// Requested stable mode group paths before lowering.
    #[cfg(feature = "persistence")]
    pub(crate) groups: std::collections::BTreeSet<PortId>,
    /// Observation-only slots never enter runtime port storage.
    #[cfg(feature = "persistence")]
    pub(crate) modes: BTreeMap<ModeIndex, (PortIndex, String)>,
    /// Optional acceptance counters for a verified input set.
    #[cfg(feature = "replay")]
    pub(crate) deliveries: Option<Box<crate::DeliveryReport>>,
    /// Optional isolated replay checker for this image.
    #[cfg(feature = "replay")]
    pub(crate) validation: Option<Box<boomerang_hosted::ReplayMonitor>>,
    /// Termination guards require logical pacing. Plain delivery substitution accepts either pacing mode.
    #[cfg(feature = "replay")]
    pub(crate) replay: super::Playback,
    /// One control handle per indexed provider.
    #[cfg(feature = "replay")]
    pub(crate) workers: Vec<std::sync::Arc<dyn boomerang_replay::Prefetch>>,
    /// Bound stream selection for this image.
    #[cfg(feature = "replay")]
    pub(crate) recording: Option<Box<Recorder>>,
    /// Receives execution telemetry.
    pub(super) observer: Option<boomerang_runtime_types::observation::ObservationHandle>,
    /// Receives physical samples and stop requests.
    pub(super) inbox: boomerang_hosted::LocalInbox<V>,
    /// Instance and action path for each producer ordinal.
    pub(super) paths: Vec<(String, String)>,
}
impl<V> Default for Inputs<V> {
    fn default() -> Self {
        Self {
            #[cfg(feature = "replay")]
            replay: super::Playback::Off,
            #[cfg(feature = "persistence")]
            groups: Default::default(),
            #[cfg(feature = "persistence")]
            modes: Default::default(),
            #[cfg(feature = "replay")]
            workers: Vec::new(),
            #[cfg(feature = "replay")]
            deliveries: None,
            #[cfg(feature = "replay")]
            validation: None,
            #[cfg(feature = "replay")]
            recording: None,
            observer: Default::default(),
            inbox: Default::default(),
            paths: Vec::new(),
        }
    }
}
/// Checks the local schedule and delay table before execution with the supplied limits.
pub(super) fn run_limited<V: PayloadSet + Send + Sync>(
    program: &LocalProgram,
    exports: BTreeMap<String, TypedExport<V>>,
    options: RunOptions,
    inputs: Inputs<V>,
) -> Result<Run> {
    let (image, local) = program.parts();
    #[cfg(feature = "replay")]
    let mut workers = Workers(inputs.workers.clone());
    let result = image.with_view(|view| {
        let view = LocalScheduleView::new(view, local.image())
            .map_err(|e| anyhow::anyhow!("{e:?}"))?
            .with_delays(program.delays())
            .ok_or_else(|| anyhow::anyhow!("invalid local delays"))?;
        let slots = program.payload_slots();
        #[cfg(feature = "replay")]
        let inputs = {
            let mut inputs = inputs;
            if !workers.0.is_empty() {
                let cancel = workers.cancellation();
                for worker in &workers.0 {
                    let wake = inputs.inbox.failure_handle();
                    let cancel = cancel.clone();
                    worker.start(Box::new(move || {
                        cancel();
                        let _ = wake.request();
                    }))?;
                }
                if options.pacing == Pacing::Logical {
                    let active = std::mem::take(&mut inputs.workers);
                    inputs
                        .inbox
                        .on_refill(move || active.iter().all(|w| w.ready().is_ok()));
                }
            }
            if let Some(mut monitor) = inputs.validation.take() {
                #[cfg(feature = "hosted-tracing")]
                let _attempt = monitor.span.clone().entered();
                if options.pacing != Pacing::Logical {
                    let error = anyhow::anyhow!("isolated replay requires logical pacing");
                    #[cfg(feature = "hosted-tracing")]
                    crate::deployment::diagnostics::reject(&error);
                    return Err(error);
                }
                let mut options = options;
                monitor.count_inputs(inputs.deliveries.take());
                monitor.prepare(inputs.recording.take(), options.timeout.take());
                let result = execute(
                    view,
                    image,
                    exports,
                    slots,
                    options,
                    inputs,
                    monitor.as_mut(),
                );
                return monitor.outcome(result, |run, recording, report| {
                    run.recording = recording;
                    run.report = Some(Box::new(report));
                });
            }
            if inputs.replay != super::Playback::Off {
                ensure!(
                    options.timeout.is_none(),
                    "replay does not accept a timeout"
                );
                if inputs.replay.requires_logical() {
                    ensure!(
                        options.pacing == Pacing::Logical,
                        "termination verification requires logical pacing"
                    );
                } else if options.pacing == Pacing::Logical {
                    boomerang_replay::validate_schedule(
                        image.actions().as_slice(),
                        image.reactions().as_slice(),
                        local.image().reactions.as_slice(),
                    )?;
                }
            }
            if let Some(mut deliveries) = inputs.deliveries.take() {
                let mut run = execute(
                    view,
                    image,
                    exports,
                    slots,
                    options,
                    inputs,
                    deliveries.as_mut(),
                )?;
                run.deliveries = Some(deliveries);
                return Ok(run);
            }
            if let Some(recording) = inputs.recording.take() {
                if !inputs.paths.is_empty()
                    || image
                        .reactions()
                        .as_slice()
                        .iter()
                        .any(|r| r.external_effect())
                {
                    eprintln!(
                        "Physical inputs or outputs prevent a full-system determinism guarantee."
                    );
                }
                #[cfg(feature = "persistence")]
                if recording.is_streaming() {
                    let mut recording = recording;
                    let wake = inputs.inbox.failure_handle();
                    let cancel = workers.cancellation();
                    let storage = inputs.inbox.storage_control();
                    let failure = recording.start_controlled(storage, move || {
                        cancel();
                        let _ = wake.request();
                    })?;
                    let mut run = execute(view, image, exports, slots, options, inputs, recording)
                        .map_err(|error| match failure.error() {
                            Some(cause) => error.context(cause),
                            None => error,
                        })?;
                    let recorder = run.recording.take().context("missing active recorder")?;
                    // A failed input reread must leave the previous destination intact.
                    workers.finish()?;
                    run.streaming = Some(Box::new(recorder.finish_streaming()?));
                    return Ok(run);
                }
                return execute(view, image, exports, slots, options, inputs, recording);
            }
            inputs
        };
        execute(view, image, exports, slots, options, inputs, ())
    })?;
    #[cfg(feature = "replay")]
    {
        workers.finish()?;
        if let Ok(run) = &result {
            if let Some(report) = run.delivery_report() {
                report.check_completion(run.terminal)?;
            }
        }
    }
    result
}

/// Ensure every exit path joins storage workers, including partial startup and unwind.
#[cfg(feature = "replay")]
struct Workers(Vec<std::sync::Arc<dyn boomerang_replay::Prefetch>>);
#[cfg(feature = "replay")]
impl Workers {
    /// Wake logical waits on every queue when any background operation fails.
    fn cancellation(&self) -> impl Fn() + Clone + Send + Sync + 'static {
        let peers: std::sync::Arc<[_]> = self.0.iter().map(std::sync::Arc::downgrade).collect();
        move || {
            for worker in peers.iter().filter_map(std::sync::Weak::upgrade) {
                worker.cancel();
            }
        }
    }

    /// Signal every worker before waiting for any one of them.
    fn shutdown(&self) {
        for worker in &self.0 {
            worker.cancel();
        }
        for worker in &self.0 {
            worker.stop();
        }
    }

    /// Join before checking errors to include failures racing with shutdown.
    fn finish(&mut self) -> Result<()> {
        self.shutdown();
        let active = std::mem::take(&mut self.0);
        active.iter().try_for_each(|worker| worker.status())
    }
}
#[cfg(feature = "replay")]
impl Drop for Workers {
    fn drop(&mut self) {
        self.shutdown();
    }
}
/// Checks exports against the image before state construction and dispatch.
fn execute<V: PayloadSet + Send + Sync, C: CaptureBinding>(
    image: LocalScheduleView<'_>,
    compiled: &OwnedEnclaveImage,
    mut exports: BTreeMap<String, TypedExport<V>>,
    payload_slots: u32,
    options: RunOptions,
    inputs: Inputs<V>,
    capture: C,
) -> Result<Run> {
    let RunOptions {
        pacing,
        timeout,
        storage: limits,
        ..
    } = options;
    // State construction consumes exports in BTreeMap order.
    let instances = exports
        .keys()
        .enumerate()
        .map(|(index, name)| (name.clone(), index))
        .collect::<BTreeMap<_, _>>();
    ensure!(
        compiled.reactor_declarations().count() == exports.len(),
        "instance set mismatch"
    );
    for (component, declaration, bounds) in compiled.reactor_declarations() {
        let name = component.to_string();
        let e = exports
            .get(&name)
            .ok_or_else(|| anyhow::anyhow!("instance set mismatch"))?;
        ensure!(
            pacing == Pacing::Native || !e.requires_clock,
            "initializer at {name} requires native pacing for #[clock]"
        );
        for child in &e.children {
            let path = e
                .identity
                .0
                .field_path(component.path(), &child.path)?
                .to_string();
            ensure!(
                exports
                    .get(&path)
                    .is_some_and(|export| export.implementation == child.implementation),
                "incompatible child {path}"
            );
        }
        ensure!(
            declaration == &e.identity.0 && bounds == e.identity.1,
            "incompatible export for {name}"
        );
    }
    ensure!(
        pacing == Pacing::Native
            || !compiled.reactor_declarations().any(|(_, decl, _)| decl
                .fields
                .iter()
                .any(|f| matches!(f, ReactorField::Physical(..)))),
        "physical actions require native pacing"
    );
    let mut destinations = BTreeMap::new();
    let mut registry = Registry(Vec::new());
    let bindings = compiled
        .required_bindings()
        .iter()
        .map(|b| (b.component().to_string(), b.symbol()))
        .collect::<Vec<_>>();
    for (name, symbol) in &bindings {
        registry.0.push(
            *exports
                .get(name)
                .and_then(|e| e.symbols.get(symbol))
                .ok_or_else(|| anyhow::anyhow!("missing export {name}.{symbol}"))?,
        );
    }
    let mut calls = TinyMap::new();
    let mut frame_bytes = 0;
    ensure!(
        image.enclave().reactions().len() == compiled.callback_arguments().len(),
        "reaction count mismatch"
    );
    for (id, row) in image.enclave().reactions().iter() {
        let (name, symbol) = bindings
            .get(row.binding().as_u32() as usize)
            .ok_or_else(|| anyhow::anyhow!("missing callback"))?;
        let instance = *instances
            .get(name)
            .ok_or_else(|| anyhow::anyhow!("unknown instance"))?;
        let method = exports
            .get_mut(name)
            .and_then(|e| e.methods.remove(symbol))
            .ok_or_else(|| anyhow::anyhow!("unknown callback"))?;
        ensure!(
            method.owner() == exports[name].implementation,
            "wrong implementation"
        );
        let callback = compiled
            .authored_callback(id)
            .ok_or_else(|| anyhow::anyhow!("missing reaction {}", method.id()))?;
        ensure!(
            callback.method.name == method.id(),
            "incompatible reaction {}",
            method.id()
        );
        let mut parameters = HeapTinyMapBuilder::heap();
        let mut members = 0;
        let bindings = callback.method.bind_arguments(callback.arguments)?;
        ensure!(
            bindings.len() == method.args().len(),
            "incompatible argument count"
        );
        for (binding, (_, role)) in bindings.into_iter().zip(method.args()) {
            let mut bank = Vec::new();
            let (path, port, timer, required) = match binding {
                ArgumentBinding::ActionRead(path, action, required) => {
                    destinations.insert((name.clone(), path.to_owned()), action);
                    (path, None, Some(action), required)
                }
                ArgumentBinding::Schedule(path, action)
                | ArgumentBinding::Presence(path, action) => (path, None, Some(action), false),
                ArgumentBinding::Read(path, port, required) => (path, Some(port), None, required),
                ArgumentBinding::Write(path, port) => (path, Some(port), None, false),
                ArgumentBinding::Bank {
                    path,
                    write,
                    members: ports,
                } => {
                    ensure!(write == (*role == Role::Write), "incompatible bank {path}");
                    members += ports.len();
                    bank = ports;
                    (path, None, None, false)
                }
                ArgumentBinding::Transition(path, _) => (path, None, None, false),
                ArgumentBinding::Tag | ArgumentBinding::Stop => ("", None, None, false),
            };
            for key in port.into_iter().chain(bank.iter().map(|m| m.1)) {
                match role {
                    Role::Read => ensure!(
                        image.enclave().reaction_use_ports(id).contains(&key),
                        "undeclared read"
                    ),
                    Role::Write => ensure!(
                        image.enclave().reaction_effect_ports(id).contains(&key),
                        "undeclared write"
                    ),
                    _ => bail!("invalid port argument {path}"),
                }
            }
            parameters
                .try_insert(Parameter {
                    path,
                    role: *role,
                    members: bank,
                    port,
                    timer,
                    required,
                })
                .map_err(|_| anyhow::anyhow!("callback argument capacity"))?;
        }
        let parameters = parameters.seal();
        frame_bytes =
            frame_bytes.max(parameters.len() * size_of::<Slot>() + members * size_of::<Member>());
        #[cfg(feature = "hosted-tracing")]
        tracing::debug!(target: "boomerang::reaction", event="bind",instance, path = name.as_str(), reaction = id.as_u32(),method=method.id());
        let key = calls.insert(Call {
            instance,
            method: method.index(),
            effect: method.effect(),
            parameters,
            members,
        });
        debug_assert_eq!(key, id);
    }

    let mut commands = Vec::new();
    let initial = image.local().capacities.commands_per_invocation as usize;

    commands.try_reserve(initial)?;
    let mut storage = LocalStorage::new(&image, limits)?;
    let rows = storage.bind(&image)?;
    let width = boomerang_hosted::ParallelWorkers::local_width(
        image.local().capacities.active_invocations as usize,
        options.workers,
    );
    let mut prepared = PreparedLocal::with_width(image, &registry, pacing, timeout, rows, width)?;
    let pool = PayloadPool::new(
        prepared.epoch(),
        PayloadRows::new(payload_slots as usize, limits.payloads)?,
    )?;
    let workers = boomerang_hosted::ParallelWorkers::new(width)?;
    let batch = if width > 1 {
        scratch(width * size_of::<Job<V>>() + exports.len() * size_of::<Option<&mut Callback>>())?
    } else {
        Bump::new()
    };
    let lanes = (0..width)
        .map(|_| Lane::new(initial, frame_bytes))
        .collect::<Result<Vec<_>>>()?;
    let actions = inputs
        .paths
        .iter()
        .map(|p| {
            destinations
                .get(p)
                .copied()
                .ok_or_else(|| anyhow::anyhow!("physical action requires a value binding"))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut states = Vec::with_capacity(exports.len());
    // Drop the inbox before states on rollback. State destructors can join blocked producers.
    let inbox = inputs.inbox;
    if let Some(handle) = inputs.observer {
        prepared.observe(handle.into());
    }
    let mut callback_error = None;
    let clock = prepared.execution_clock();
    let result = prepared.execute_with_inputs(
        |_| -> Result<_> {
            for export in exports.into_values() {
                states.push((export.initialize)(clock.clone())?);
            }
            Ok(Execution::<V, C> {
                capture,
                #[cfg(feature = "persistence")]
                modes: inputs.modes,
                callback_error: &mut callback_error,
                overwrote_present_output: false,
                states: core::mem::take(&mut states),
                calls: &calls,
                pool,
                workers,
                batch,
                lanes,
                limit: limits.commands.unwrap_or(usize::MAX),
                commands,
            })
        },
        inbox,
        actions,
    );
    let (outcome, bindings) = match result {
        Ok(run) => run,
        Err(error) => {
            if matches!(
                error.downcast_ref(),
                Some(boomerang_runtime::error::ExecutionError::Invocation)
            ) {
                if let Some(message) = callback_error {
                    return Err(error.context(message));
                }
            }
            return Err(error);
        }
    };
    match outcome {
        RunOutcome::Terminal(terminal) => Ok(Run {
            #[cfg(feature = "replay")]
            recording: bindings.capture.finish(),
            #[cfg(feature = "persistence")]
            streaming: None,
            #[cfg(feature = "replay")]
            deliveries: None,
            #[cfg(feature = "replay")]
            report: None,
            identity: None,
            overwrote_present_output: bindings.overwrote_present_output,
            terminal,
            states: instances.into_keys().zip(bindings.states).collect(),
        }),
        RunOutcome::Pending { wait, .. } => bail!("unresolved prerequisite {wait:?}"),
    }
}
