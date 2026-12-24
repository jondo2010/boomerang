//! Native physical time for hosted execution.
//!
//! Application wiring constructs a [`NativeClock`] before runtime setup.
//! Each clock retains one immutable monotonic origin and execution epoch.
//! The shared `Clock` implementation samples elapsed time without synchronization or allocation.
//! [`NativeClock::deadline`] converts matching execution samples into checked native instants.
//! The synchronous runner waits on the caller's thread; deployment workers use interruptible signal waits.

use boomerang_runtime::{
    error::ExecutionError,
    execution::timing::Clock,
    time::{ClockSample, ExecutionEpoch},
};
use std::time::Instant;

/// Application time measured from one native monotonic origin.
///
/// Application wiring creates this clock before it prepares runtime resources.
/// Clones preserve both the origin and execution epoch.
/// Separate calls to [`Self::new`] capture separate origins, even with the same epoch.
#[derive(Clone)]
pub struct NativeClock {
    /// Origin shared by samples and physical-release waits.
    origin: Instant,
    /// Execution identity attached to every clock sample.
    epoch: ExecutionEpoch,
    /// Test-only one-shot sample failure that detects an invalid retry after failure.
    #[cfg(test)]
    broken_sample: Option<bool>,
}

impl NativeClock {
    /// Captures a monotonic origin for the execution identity `epoch` before application setup.
    pub fn new(epoch: ExecutionEpoch) -> Self {
        Self {
            origin: Instant::now(),
            epoch,
            #[cfg(test)]
            broken_sample: None,
        }
    }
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
