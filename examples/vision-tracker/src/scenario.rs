//! Settings that determine the initial state and timing of the processing subsystem.
use crate::policy::Phase;
use anyhow::{ensure, Result};
use facet::Facet;
use std::time::Duration;

/// Reproduce the processing conditions independently of current defaults.
#[derive(Clone, Copy, Debug, PartialEq, Facet)]
pub struct ScenarioConfig {
    /// Maximum age of a fresh result.
    #[facet(proxy = boomerang_codec::DurationProxy)]
    pub freshness_budget: Duration,
    /// Extra latency at startup.
    #[facet(proxy = boomerang_codec::OptionalDurationProxy)]
    pub initial_delay: Option<Duration>,
    /// Latency when a command enables delay.
    #[facet(proxy = boomerang_codec::DurationProxy)]
    pub simulated_delay: Duration,
    /// Policy mode at startup.
    pub initial_mode: Phase,
}

impl ScenarioConfig {
    /// Hold a reply across a full 200 ms degraded sampling period.
    pub fn scripted() -> Self {
        Self {
            freshness_budget: Duration::from_millis(100),
            initial_delay: None,
            simulated_delay: Duration::from_millis(450),
            initial_mode: Phase::Idle,
        }
    }

    /// Interactive controls restore the requested delay after a toggle.
    pub fn interactive(initial_ms: Option<u64>) -> Self {
        let initial_delay = initial_ms.map(Duration::from_millis);
        Self {
            initial_delay,
            simulated_delay: initial_delay.unwrap_or(Duration::from_millis(150)),
            freshness_budget: Duration::from_millis(100),
            initial_mode: Phase::Idle,
        }
    }

    /// The modal timers always start in Idle.
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.initial_mode == Phase::Idle,
            "unsupported initial mode {:?}, expected Idle",
            self.initial_mode
        );
        Ok(())
    }
}

/// Explicit budget change applied to one replay execution.
#[derive(Clone, Copy, Debug, PartialEq, Facet)]
pub struct FreshnessOverride {
    /// Freshness limit from the source recording.
    #[facet(proxy = boomerang_codec::DurationProxy)]
    pub original: Duration,
    /// Freshness limit used for this execution.
    #[facet(proxy = boomerang_codec::DurationProxy)]
    pub replacement: Duration,
}

impl FreshnessOverride {
    pub(crate) fn new(original: Duration, replacement: Duration) -> Result<Self> {
        ensure!(!replacement.is_zero(), "freshness budget must be positive");
        ensure!(
            replacement != original,
            "freshness budget matches the source"
        );
        Ok(Self {
            original,
            replacement,
        })
    }
}
