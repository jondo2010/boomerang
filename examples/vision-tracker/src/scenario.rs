//! Settings that determine the initial state and timing of the processing subsystem.
use crate::application::Streams;
use crate::policy::Phase;
use anyhow::{ensure, Result};
use boomerang::{replay::Mcap, Capture, Recording};
use facet::Facet;
use std::path::Path;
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

/// Burn execution backend selected for live inference.
#[derive(Clone, Copy, Debug, Facet, PartialEq)]
#[repr(u8)]
pub enum DetectorBackend {
    /// CPU inference through Burn Flex.
    Flex,
    /// GPU inference through Burn WGPU.
    Wgpu,
}

impl DetectorBackend {
    pub(crate) fn select(cpu: bool) -> Self {
        if cpu {
            Self::Flex
        } else {
            Self::Wgpu
        }
    }
}

/// Initial settings for typed readback of a live input recording.
#[derive(Clone, Copy, Debug, Facet, PartialEq)]
pub struct LiveConfig {
    /// Effective tracker settings before the first command.
    pub scenario: ScenarioConfig,
    /// Inference backend used during capture.
    pub backend: DetectorBackend,
    /// Capture and delivery offsets use the same scheduler origin.
    pub shared_origin_version: u8,
}

impl LiveConfig {
    pub(crate) const SHARED_ORIGIN_VERSION: u8 = 1;

    pub(crate) fn new(delay_ms: Option<u64>, cpu: bool) -> Self {
        Self {
            shared_origin_version: Self::SHARED_ORIGIN_VERSION,
            scenario: ScenarioConfig::interactive(delay_ms),
            backend: DetectorBackend::select(cpu),
        }
    }

    pub(crate) fn capture(&self, streams: &Streams, path: &Path) -> Result<Capture> {
        Ok(Recording::persistent()
            .configuration(self)
            .with_source_revision(option_env!("VISION_TRACKER_REVISION"))
            .capture(&streams.frame)
            .capture(&streams.command)
            .write_to(Mcap::create(path)?))
    }
}
