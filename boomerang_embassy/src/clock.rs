//! Convert Embassy clock readings to scheduler time for one execution epoch.

use boomerang_runtime::{
    error::ExecutionError,
    execution::timing::Clock,
    time::{ClockSample, ExecutionEpoch},
};
use embassy_time::Instant;

/// An execution timeline with an origin in the application's Embassy time driver.
#[derive(Clone, Copy, Debug)]
pub struct EmbassyClock {
    /// Identifies samples that share this timeline.
    epoch: ExecutionEpoch,
    /// Embassy instant at zero elapsed time.
    origin: Instant,
}

impl EmbassyClock {
    /// Captures the current Embassy instant as this execution's origin.
    pub fn new(epoch: ExecutionEpoch) -> Self {
        Self::with_origin(epoch, Instant::now())
    }

    /// Shares an explicit origin with other clocks in the same execution epoch.
    pub const fn with_origin(epoch: ExecutionEpoch, origin: Instant) -> Self {
        Self { epoch, origin }
    }

    /// Converts an execution deadline to an Embassy instant without releasing it early.
    ///
    /// Fractional ticks round up. Foreign epochs and arithmetic overflow return `ExecutionError::Timing`.
    pub fn deadline(&self, sample: ClockSample) -> Result<Instant, ExecutionError> {
        if sample.epoch != self.epoch {
            return Err(ExecutionError::Timing);
        }
        let scaled = sample
            .elapsed
            .as_nanos()
            .checked_mul(u128::from(embassy_time::TICK_HZ))
            .ok_or(ExecutionError::Timing)?;
        let ticks =
            u64::try_from(scaled.div_ceil(1_000_000_000)).map_err(|_| ExecutionError::Timing)?;
        self.origin
            .as_ticks()
            .checked_add(ticks)
            .map(Instant::from_ticks)
            .ok_or(ExecutionError::Timing)
    }
}

impl AsRef<EmbassyClock> for EmbassyClock {
    fn as_ref(&self) -> &Self {
        self
    }
}

impl Clock for EmbassyClock {
    /// Samples elapsed ticks with checked subtraction and nanosecond truncation.
    fn sample(&mut self) -> Result<ClockSample, ExecutionError> {
        let ticks = Instant::now()
            .as_ticks()
            .checked_sub(self.origin.as_ticks())
            .ok_or(ExecutionError::Timing)?;
        let seconds = ticks / embassy_time::TICK_HZ;
        let remainder = ticks % embassy_time::TICK_HZ;
        let nanos = u128::from(remainder) * 1_000_000_000 / u128::from(embassy_time::TICK_HZ);
        Ok(ClockSample {
            epoch: self.epoch,
            elapsed: core::time::Duration::new(seconds, nanos as u32),
        })
    }
}
