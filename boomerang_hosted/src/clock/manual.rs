//! Host-driven physical time. Sampling never takes the deadline lock.
//! Registration and advancement serialize the check for an already reached deadline.
use super::*;
use crate::HostedSignal;
use boomerang_runtime::execution::failure::FailureSignal;
use std::{
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::Duration,
};

/// Application-defined physical timeline. The epoch identifies one run on this timeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockDomainId(pub u64);

/// Exclusive authority to advance a manual deployment. Keep it until the workers join.
pub struct ManualClock {
    /// Read access to the timeline this handle controls.
    reader: ClockReader,
}

/// Read-only access to one physical timeline. Clones cannot advance or close it.
#[derive(Clone)]
pub struct ClockReader(Arc<Timeline>);

/// Single-use source for [`crate::DeploymentRunner::add_prepared_deployment`].
/// The runner retains it until all workers join. Dropping it closes every reader.
pub struct ManualClockRegistration {
    /// Clock shared with the deployment and its input producers.
    reader: ClockReader,
}

/// Timeline shared by the control handle and all readers.
struct Timeline {
    /// Physical timeline selected by the host.
    domain: ClockDomainId,
    /// Registration publishes the epoch and failure state together.
    binding: OnceLock<Binding>,
    /// Elapsed nanoseconds published for lock-free sampling.
    nanos: AtomicU64,
    /// Local clock closure or failure before the coordinator selects a cause.
    terminal: OnceLock<ExecutionError>,
    /// Worker deadlines protected against concurrent advances.
    slots: Mutex<Vec<Slot>>,
}

/// Execution identity and failure state shared with the registered workers.
struct Binding {
    /// Epoch from the prepared deployment.
    epoch: ExecutionEpoch,
    /// Coordinator decision retained after the worker signals disappear.
    failure: Arc<OnceLock<ExecutionError>>,
}

/// One reusable wait registration per Enclave.
struct Slot {
    /// Existing worker notification endpoint.
    signal: HostedSignal,
    /// Next required clock sample, if any.
    deadline: Option<Duration>,
}

impl ManualClock {
    /// Create a single-use registration source and the host controller for this domain.
    /// Registration supplies the execution epoch. Until then, sampling and advancement return `StaleIdentity`.
    #[allow(clippy::new_ret_no_self)]
    pub fn new(domain: ClockDomainId) -> (ManualClockRegistration, Self) {
        let reader = ClockReader(Arc::new(Timeline {
            domain,
            binding: OnceLock::new(),
            nanos: AtomicU64::new(0),
            terminal: OnceLock::new(),
            slots: Mutex::default(),
        }));
        (
            ManualClockRegistration {
                reader: reader.clone(),
            },
            Self { reader },
        )
    }
}

impl ManualClockRegistration {
    /// Serialize binding with closure and advancement before publishing the execution identity.
    pub(crate) fn bind(
        &self,
        epoch: ExecutionEpoch,
        failure: Arc<OnceLock<ExecutionError>>,
    ) -> Result<ManualClockSource, ExecutionError> {
        let timeline = &self.reader.0;
        let _slots = timeline.slots.lock().unwrap();
        if let Some(error) = timeline.terminal.get() {
            return Err(*error);
        }
        timeline
            .binding
            .set(Binding { epoch, failure })
            .map_err(|_| ExecutionError::StaleIdentity)?;
        Ok(ManualClockSource::new(self.reader.clone()))
    }

    /// Allocate exactly one reusable slot per worker before launch.
    pub(crate) fn attach(&self, signals: &[HostedSignal]) -> Result<(), ExecutionError> {
        let mut slots = self.reader.0.slots.lock().unwrap();
        self.reader.now()?;
        *slots = signals
            .iter()
            .cloned()
            .map(|signal| Slot {
                signal,
                deadline: None,
            })
            .collect();
        Ok(())
    }
}

impl Drop for ManualClockRegistration {
    fn drop(&mut self) {
        let mut slots = self.reader.0.slots.lock().unwrap();
        let _ = self.reader.0.terminal.set(ExecutionError::StaleIdentity);
        slots.clear();
    }
}

impl ManualClock {
    /// Give an adapter access to the clock without granting control.
    pub fn reader(&self) -> ClockReader {
        self.reader.clone()
    }

    /// Record the elapsed time reached by the plant. Equal samples have no effect.
    /// A backward step or a value outside the u64 nanosecond range faults the deployment.
    pub fn advance_to(&mut self, elapsed: Duration) -> Result<(), ExecutionError> {
        let clock = &self.reader;
        let mut slots = clock.0.slots.lock().unwrap();
        let now = clock.now()?;
        if elapsed == now {
            return Ok(());
        }
        let Some(nanos) = u64::try_from(elapsed.as_nanos())
            .ok()
            .filter(|_| elapsed > now)
        else {
            drop(slots);
            self.fail();
            return Err(ExecutionError::Timing);
        };
        clock.0.nanos.store(nanos, Ordering::Release);
        for slot in slots.iter_mut() {
            if slot.deadline.is_some_and(|at| at <= elapsed) {
                slot.deadline = None;
                if !slot.signal.publish_control() {
                    drop(slots);
                    self.fail();
                    return Err(ExecutionError::GenerationExhausted);
                }
            }
        }
        Ok(())
    }

    /// End the clock. An active deployment cannot continue without physical time.
    pub fn close(&mut self) {
        self.terminate(ExecutionError::StaleIdentity);
    }

    /// Fault the clock and interrupt all workers, including workers without a deadline.
    pub fn fail(&mut self) {
        self.terminate(ExecutionError::Timing);
    }

    /// Record the first terminal event before notifying the signal group.
    fn terminate(&self, reason: ExecutionError) {
        let timeline = &self.reader.0;
        let slots = timeline.slots.lock().unwrap();
        if timeline
            .binding
            .get()
            .is_some_and(|binding| binding.failure.get().is_some())
            || timeline.terminal.set(reason).is_err()
        {
            return;
        }
        let signal = slots.first().map(|slot| slot.signal.clone());
        drop(slots);
        // Failure publication can wait for the coordinator. Never hold the registry lock here.
        if let Some(signal) = signal {
            signal.latch(reason);
        }
    }
}
impl Drop for ManualClock {
    fn drop(&mut self) {
        self.close();
    }
}

impl ClockReader {
    /// Physical domain selected when the host created the clock.
    pub fn domain(&self) -> ClockDomainId {
        self.0.domain
    }
    /// Execution that owns the samples, or `None` before registration.
    pub fn epoch(&self) -> Option<ExecutionEpoch> {
        self.0.binding.get().map(|binding| binding.epoch)
    }
    /// Read elapsed time without a lock or a channel operation.
    pub fn now(&self) -> Result<Duration, ExecutionError> {
        Ok(self.snapshot()?.elapsed)
    }
    /// Read the identity and elapsed time from one published binding.
    fn snapshot(&self) -> Result<ClockSample, ExecutionError> {
        let binding = self.0.binding.get().ok_or(ExecutionError::StaleIdentity)?;
        let nanos = self.0.nanos.load(Ordering::Acquire);
        if let Some(error) = binding.failure.get().or_else(|| self.0.terminal.get()) {
            return Err(*error);
        }
        Ok(ClockSample {
            epoch: binding.epoch,
            elapsed: Duration::from_nanos(nanos),
        })
    }
    /// Return false when the worker must resample instead of sleeping.
    pub(crate) fn arm(&self, worker: usize, deadline: Duration) -> Result<bool, ExecutionError> {
        let mut slots = self.0.slots.lock().unwrap();
        let future = deadline > self.now()?;
        slots[worker].deadline = future.then_some(deadline);
        Ok(future)
    }
    /// Remove the deadline after an interruption or a timed release.
    pub(crate) fn cancel(&self, worker: usize) {
        self.0.slots.lock().unwrap()[worker].deadline = None;
    }
}
impl Clock for ClockReader {
    fn sample(&mut self) -> Result<ClockSample, ExecutionError> {
        self.snapshot()
    }
}

/// One worker's sampling cursor. Input producers get independent copies.
#[derive(Clone)]
pub struct ManualClockSource {
    /// Shared read authority for this clock.
    reader: ClockReader,
    /// Last time this worker presented to the runtime.
    last: Duration,
    /// Outbound logical routes that require a new bound on each clock advance.
    pub(crate) refresh_routes: bool,
}

impl ManualClockSource {
    /// Create a worker cursor at the initial sample.
    fn new(reader: ClockReader) -> Self {
        Self {
            reader,
            last: Duration::ZERO,
            refresh_routes: false,
        }
    }

    /// Execution identity for worker preflight.
    pub(crate) fn epoch(&self) -> ExecutionEpoch {
        self.reader
            .epoch()
            .expect("worker clock is bound at registration")
    }
    /// Return the sample used to calculate the current wait.
    pub(crate) fn last_sample(&self) -> Duration {
        self.last
    }

    /// A clock advance that precedes registration requires a new scheduler turn.
    /// All other interruptions use the same retained worker notification.
    pub(crate) fn wait_for_advance(
        &self,
        signal: &HostedSignal,
        observed: boomerang_runtime::execution::failure::WakeToken,
        deadline: Option<Duration>,
    ) {
        let Some(deadline) = deadline else {
            return signal.wait(observed, None);
        };
        let worker = signal.worker_index();
        match self.reader.arm(worker, deadline) {
            Ok(false) => signal.publish(),
            Ok(true) => {
                signal.wait(observed, None);
                self.reader.cancel(worker);
            }
            Err(error) => signal.latch(error),
        }
    }
}
impl Clock for ManualClockSource {
    fn sample(&mut self) -> Result<ClockSample, ExecutionError> {
        let sample = self.reader.sample()?;
        self.last = sample.elapsed;
        Ok(sample)
    }
}

#[cfg(test)]
mod tests;
