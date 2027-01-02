//! Native physical time for hosted execution.
//!
//! Application wiring constructs a [`NativeClock`] before runtime setup.
//! Registration binds the captured origin to the prepared execution epoch.
//! Native time reads use the monotonic host clock. Manual time reads use the shared atomic sample.
//! [`NativeClock::deadline`] converts matching execution samples into checked native instants.
//! The synchronous runner waits on the caller's thread; deployment workers use interruptible signal waits.

use boomerang_runtime::{
    error::ExecutionError,
    execution::timing::Clock,
    time::{ClockSample, ExecutionEpoch},
};
use std::time::Instant;
#[cfg(feature = "manual-clock")]
pub(crate) mod manual;

/// Monotonic time since logical zero of one native execution.
///
/// An external producer can clone this handle to timestamp input before delivery.
#[derive(Clone, Debug)]
pub struct ExecutionClock(pub(crate) Instant);

impl ExecutionClock {
    /// Sample the same elapsed time that the scheduler uses for physical admission.
    pub fn elapsed(&self) -> std::time::Duration {
        self.0.elapsed()
    }
}

/// Application time measured from one native monotonic origin.
///
/// Application wiring creates this clock before it prepares runtime resources.
/// [`NativeClock::new`] captures the origin. Prepared deployments supply the epoch at registration.
/// For standalone applications, call [`NativeClock::bind`] with the execution epoch.
/// Only a bound clock implements the runtime clock trait.
#[derive(Clone)]
pub struct NativeClock<E = ExecutionEpoch> {
    /// Origin shared by samples and physical-release waits.
    origin: Instant,
    /// Execution identity attached to every clock sample.
    epoch: E,
    /// Test-only one-shot sample failure that detects an invalid retry after failure.
    #[cfg(test)]
    broken_sample: Option<bool>,
}

impl Default for NativeClock<()> {
    fn default() -> Self {
        Self::new()
    }
}

impl NativeClock<()> {
    /// Capture the monotonic origin before application setup.
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
            epoch: (),
            #[cfg(test)]
            broken_sample: None,
        }
    }

    /// Bind this origin to an execution outside aggregate deployment registration.
    pub fn bind(self, epoch: ExecutionEpoch) -> NativeClock {
        NativeClock {
            origin: self.origin,
            epoch,
            #[cfg(test)]
            broken_sample: self.broken_sample,
        }
    }
}

impl NativeClock {
    /// Map a release to this execution's monotonic native origin.
    ///
    /// `release.elapsed` measures the required offset from this clock's origin.
    ///
    /// # Errors
    ///
    /// Returns [`ExecutionError::Timing`] if `release.epoch` differs or the native instant cannot represent the offset.
    pub fn deadline(&self, release: ClockSample) -> Result<Instant, ExecutionError> {
        if release.epoch != self.epoch {
            return Err(ExecutionError::Timing);
        }
        self.origin
            .checked_add(release.elapsed)
            .ok_or(ExecutionError::Timing)
    }
    #[cfg(test)]
    pub(crate) fn with_origin_for_test(mut self, origin: Instant) -> Self {
        self.origin = origin;
        self
    }
    #[cfg(test)]
    pub(crate) fn with_sample_failure(mut self) -> Self {
        self.broken_sample = Some(false);
        self
    }
    /// Execution identity for worker preflight.
    pub(crate) fn epoch(&self) -> ExecutionEpoch {
        self.epoch
    }
    /// Read the execution origin for native pacing observations.
    pub fn origin(&self) -> Instant {
        self.origin
    }
    /// Wait on the caller's thread until this execution reaches the required offset.
    ///
    /// `release` supplies the required epoch and elapsed offset from this clock's origin.
    /// An elapsed release returns immediately.
    /// This sleep has no input, stop, or failure notification path.
    /// Deployment workers instead combine [`Self::deadline`] with interruptible signal waits.
    ///
    /// # Errors
    ///
    /// Returns [`ExecutionError::Timing`] if `release.epoch` differs from this clock's epoch.
    pub fn wait_until(&self, release: ClockSample) -> Result<(), ExecutionError> {
        self.wait_in(release, Default::default())
    }

    /// Mark a real sleep separately from permission to wait.
    pub(crate) fn wait_in(
        &self,
        release: ClockSample,
        scope: boomerang_runtime::diagnostics::Scope<'_>,
    ) -> Result<(), ExecutionError> {
        if release.epoch != self.epoch {
            return Err(ExecutionError::Timing);
        }
        while let Some(remaining) = release.elapsed.checked_sub(self.origin.elapsed()) {
            if remaining.is_zero() {
                break;
            }
            scope.record(boomerang_runtime::diagnostics::Event::Lifecycle("sleep"));
            std::thread::sleep(remaining);
        }
        Ok(())
    }
}

impl Clock for NativeClock {
    /// Sample elapsed monotonic time without wall-clock adjustment or allocation.
    fn sample(&mut self) -> Result<ClockSample, ExecutionError> {
        #[cfg(test)]
        if let Some(failed) = &mut self.broken_sample {
            assert!(!*failed, "failed execution resampled its broken clock");
            *failed = true;
            return Err(ExecutionError::Timing);
        }
        Ok(ClockSample {
            epoch: self.epoch,
            elapsed: self.origin.elapsed(),
        })
    }
}
