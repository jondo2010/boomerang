//! Parallel callback dispatch through prepared, disjoint frame borrows.

use crate::{
    deployment::{control::Control, Executor},
    FailureCause, HostedFailure, HostedSignal, WorkerPhase,
};
use boomerang_runtime::{
    error::ExecutionError,
    execution::{
        driver::{
            BatchCallbackOutcome, CallbackFrame, CallbackResult, FrameBindings, FrameSession,
        },
        failure::FailureSignal,
        invocation::{callback_failure, ActualInvocation, Invocation},
    },
    sched::{
        effects::{EffectPolicy, OutputOutcome},
        machine::Machine,
    },
    storage::{scheduler::SchedulerStorage, BatchSlot},
};
use boomerang_runtime_types::image::EnclaveId;
use rayon::{prelude::*, ThreadPool, ThreadPoolBuilder};
use std::{
    any::Any,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::Arc,
    thread::{self, JoinHandle},
};
use tinymap::{InlineStorage, Key, TinyVecBuilder};

/// Persistent native workers for one Enclave's parallel callback batches.
///
/// Each Enclave owns its pool so blocked reactions cannot exhaust a peer's helpers.
/// Explicit joins complete thread-local cleanup before the Enclave reports shutdown.
pub struct ParallelWorkers {
    /// Native callback pool when the selected width exceeds one.
    pool: Option<ThreadPool>,
    /// Join handles for every helper the pool starts.
    threads: Vec<JoinHandle<()>>,
}

impl ParallelWorkers {
    /// Limit native concurrency to the schedule capacity and the caller's worker budget.
    pub fn local_width(capacity: usize, requested: Option<std::num::NonZeroUsize>) -> usize {
        thread::available_parallelism()
            .map_or(1, usize::from)
            .min(capacity)
            .min(requested.map_or(usize::MAX, usize::from))
    }

    /// Run disjoint jobs and join their borrows before the owner imports results.
    pub fn dispatch<T: Send>(&self, jobs: &mut [T], run: impl Fn(&mut T) + Sync + Send) {
        if let Some(pool) = &self.pool {
            pool.install(|| jobs.par_iter_mut().for_each(run));
        } else {
            jobs.iter_mut().for_each(run);
        }
    }

    /// Starts the requested number of helper threads.
    ///
    /// Width one uses the Enclave thread exclusively.
    /// Width must fit the native pool's thread limit.
    pub fn new(width: usize) -> Result<Self, ExecutionError> {
        if width == 0 || width > rayon::max_num_threads() {
            return Err(ExecutionError::Capacity {
                resource: "callback worker width",
            });
        }

        let mut workers = Self {
            pool: None,
            threads: Vec::with_capacity(if width > 1 { width } else { 0 }),
        };
        if width > 1 {
            workers.pool = Some(
                ThreadPoolBuilder::new()
                    .num_threads(width)
                    .spawn_handler(|worker| {
                        let handle = thread::Builder::new()
                            .name(format!("boomerang-callback-{}", worker.index()))
                            .spawn(crate::worker::prepare(move || worker.run()))?;
                        workers.threads.push(handle);
                        Ok(())
                    })
                    .build()
                    .map_err(|_| ExecutionError::Platform)?,
            );
        }
        Ok(workers)
    }
}

impl Drop for ParallelWorkers {
    fn drop(&mut self) {
        // The pool requests thread termination when its last owner drops.
        drop(self.pool.take());
        for thread in self.threads.drain(..) {
            if let Err(panic) = thread.join() {
                // A panic payload can run authored destructors.
                drop_panic_payload(panic);
            }
        }
    }
}

/// Private staging and actual return evidence for one batch slot.
#[derive(Default)]
struct Lane<J> {
    /// Typed outputs before the Enclave worker converts them to payload handles.
    journal: J,
    /// Actual outcome awaiting the portable driver.
    outcome: Option<BatchCallbackOutcome>,
}

/// Rayon runs only prepared reaction frames. The Enclave retains the bindings.
pub(crate) struct RayonExecutor<J, const LANES: usize> {
    /// Native helpers owned until the Enclave completes cleanup.
    workers: ParallelWorkers,
    /// Journals indexed by the machine's live batch slots.
    lanes: Box<[Lane<J>]>,
    /// Slots with results that still require cleanup.
    active: Vec<BatchSlot>,
    /// Journal selected for ordered transfer to the binding.
    selected: Option<BatchSlot>,
    /// First failure and wake service.
    signal: HostedSignal,
    /// Owner for failure reports.
    enclave: EnclaveId<'static>,
    /// Deployment abort state checked immediately before reaction entry.
    control: Arc<Control>,
}

impl<J: Default, const LANES: usize> RayonExecutor<J, LANES> {
    /// Allocate only the selected width before the startup barrier.
    pub(crate) fn new(
        width: usize,
        control: &Arc<Control>,
        signal: &HostedSignal,
        enclave: EnclaveId<'static>,
    ) -> Result<Self, ExecutionError> {
        Ok(Self {
            workers: ParallelWorkers::new(width)?,
            lanes: std::iter::repeat_with(Lane::default).take(width).collect(),
            active: Vec::with_capacity(width),
            selected: None,
            signal: signal.clone(),
            enclave,
            control: control.clone(),
        })
    }
}

impl<B, const LANES: usize> Executor<B> for RayonExecutor<B::Journal, LANES>
where
    B: FrameBindings,
    B::Journal: Send,
    for<'a> B::Frame<'a>: Send,
{
    fn enabled(&self) -> bool {
        self.workers.pool.is_some()
    }

    fn dispatch<'a, S: SchedulerStorage, E: EffectPolicy<Permits = ()>>(
        &mut self,
        bindings: &mut B,
        machine: &Machine<'_, S, E>,
        tickets: impl Iterator<Item = &'a Invocation<()>>,
    ) -> bool {
        let Some(pool) = &self.workers.pool else {
            return false;
        };
        debug_assert!(self.active.is_empty());
        // Tickets arrive in slot order. Split off one exclusive journal per live ticket.
        let mut lanes = self.lanes.iter_mut().enumerate();
        let mut jobs = TinyVecBuilder::<_, InlineStorage<_, LANES>>::inline();
        {
            let mut session = bindings.frame_session();
            for ticket in tickets {
                let slot = ticket.slot();
                let Some((_, lane)) = lanes.find(|(i, _)| *i == slot.index()) else {
                    return false;
                };
                let Ok(frame) = session.prepare(machine, ticket, ActualInvocation::Body) else {
                    return false;
                };
                if jobs
                    .try_push((slot, Some(frame), lane, machine.trace_ticket(ticket)))
                    .is_err()
                {
                    return false;
                }
            }
        }
        if jobs.len() < 2 {
            return false;
        }
        let mut jobs = jobs.seal();
        self.active
            .extend(jobs.as_ref().as_slice().iter().map(|job| job.0));
        let signal = &self.signal;
        let enclave = self.enclave;
        let control = &self.control;
        let mut jobs = jobs.as_mut();
        pool.install(move || {
            jobs.as_mut_slice()
                .par_iter_mut()
                .for_each(|(_, frame, lane, trace)| {
                    let frame = frame.take().expect("each job runs once");
                    lane.outcome = Some(run_frame(
                        frame,
                        &mut lane.journal,
                        signal,
                        enclave,
                        *trace,
                        || control.parallel_abort_requested(),
                    ));
                });
        });
        true
    }

    fn take_outcome(&mut self, slot: BatchSlot) -> Option<BatchCallbackOutcome> {
        self.lanes.get_mut(slot.index())?.outcome.take()
    }

    fn select(&mut self, slot: BatchSlot) {
        self.selected = Some(slot);
    }

    fn result<'a>(&'a mut self, bindings: &'a mut B) -> impl CallbackResult + 'a {
        bindings.frame_result(
            self.selected
                .map(|slot| &mut self.lanes[slot.index()].journal),
        )
    }

    fn discard(&mut self, bindings: &mut B) {
        self.selected = None;
        for slot in self.active.drain(..) {
            let lane = &mut self.lanes[slot.index()];
            lane.outcome = None;
            if let Err(panic) = catch_unwind(AssertUnwindSafe(|| {
                bindings.frame_result(Some(&mut lane.journal)).discard()
            })) {
                latch_panic(&self.signal, self.enclave, panic);
            }
        }
    }
}

/// Runs one eligible frame under panic supervision.
fn run_frame<F: CallbackFrame>(
    frame: F,
    journal: &mut F::Journal,
    signal: &HostedSignal,
    enclave: EnclaveId<'static>,
    trace: boomerang_runtime::diagnostics::Callback<'_>,
    abort_requested: impl FnOnce() -> bool,
) -> BatchCallbackOutcome {
    if signal.failure().is_some() || abort_requested() {
        if let Err(panic) = catch_unwind(AssertUnwindSafe(|| drop(frame))) {
            latch_panic(signal, enclave, panic);
        }
        return BatchCallbackOutcome {
            actual: ActualInvocation::Skipped,
            effect: OutputOutcome::NotReported,
        };
    }

    let latch = |error| {
        signal.latch_hosted(HostedFailure {
            enclave: Some(enclave),
            operation: WorkerPhase::Callback,
            cause: FailureCause::Runtime(error),
        });
    };
    let mut rejected = false;
    let mut reject = |error| {
        rejected = true;
        latch(error);
    };
    trace.record("enter");
    let outcome = match catch_unwind(AssertUnwindSafe(|| frame.run(journal, &mut reject))) {
        Ok(outcome) => {
            let failure = callback_failure(&outcome, None);
            if let Some(error) = failure {
                latch(error);
            }
            BatchCallbackOutcome {
                actual: if rejected || failure.is_some() {
                    ActualInvocation::Failed
                } else {
                    ActualInvocation::Body
                },
                effect: outcome.effect,
            }
        }
        Err(panic) => {
            latch_panic(signal, enclave, panic);
            BatchCallbackOutcome {
                actual: ActualInvocation::Failed,
                effect: OutputOutcome::NotReported,
            }
        }
    };
    trace.record(if outcome.actual == ActualInvocation::Failed {
        "failed"
    } else {
        "return"
    });
    outcome
}

/// Publishes the panic cause before it destroys the panic payload.
fn latch_panic(signal: &HostedSignal, enclave: EnclaveId<'static>, panic: Box<dyn Any + Send>) {
    let message = if let Some(message) = panic.downcast_ref::<&str>() {
        (*message).to_owned()
    } else if let Some(message) = panic.downcast_ref::<String>() {
        message.clone()
    } else {
        "non-string panic payload".into()
    };
    signal.latch_hosted(HostedFailure {
        enclave: Some(enclave),
        operation: WorkerPhase::Callback,
        cause: FailureCause::Panic(message),
    });
    drop_panic_payload(panic);
}

/// Contains an unwind from a destructor on the panic payload.
fn drop_panic_payload(panic: Box<dyn Any + Send>) {
    if let Err(repeated) = catch_unwind(AssertUnwindSafe(|| drop(panic))) {
        // Dropping a second unwind payload could repeat the same destructor panic.
        std::mem::forget(repeated);
    }
}

#[cfg(test)]
mod tests;
