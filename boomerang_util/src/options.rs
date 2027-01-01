//! Shared diagnostics for live applications and generated deployments.
#[cfg(feature = "bounded-tracing")]
use anyhow::Context;
use anyhow::Result;
use clap::Parser;
use tracing_subscriber::EnvFilter;
#[cfg(feature = "hosted-telemetry")]
mod telemetry;

/// Select tracing and optional scheduler telemetry.
#[derive(Default, Parser)]
pub struct RunnerOptions {
    #[cfg(feature = "hosted-telemetry")]
    #[command(flatten)]
    telemetry: telemetry::Options,

    /// Trace to stderr. The default filter selects reactions. Use boomerang::replay=debug for replay decisions.
    #[arg(long, num_args = 0..=1, default_missing_value = "boomerang::reaction=trace", value_name = "FILTER")]
    trace: Option<EnvFilter>,

    /// Keep the newest records and write JSON Lines to stderr at shutdown.
    #[cfg(feature = "bounded-tracing")]
    #[arg(long, num_args=0..=1,require_equals=true,default_missing_value="64",value_name="RECORDS",conflicts_with="trace")]
    bounded_trace: Option<std::num::NonZeroUsize>,
}

/// Retain the exporter and subscribers until all workers stop.
#[must_use = "keep diagnostics alive through scheduler shutdown"]
pub struct RunnerDiagnostics {
    #[cfg(feature = "hosted-telemetry")]
    exporter: Option<crate::telemetry::TelemetryExporter>,
    _trace: Option<crate::tracing_setup::TracingGuard>,
    #[cfg(feature = "bounded-tracing")]
    _capture: Option<crate::tracing_setup::BoundedTracingGuard>,
}

impl RunnerOptions {
    /// Parse diagnostics before the application changes terminal settings.
    pub fn from_cli() -> Self {
        Self::parse()
    }

    /// Start diagnostics for a build without scheduler observation sources.
    pub fn start(mut self) -> Result<RunnerDiagnostics> {
        #[cfg(feature = "hosted-telemetry")]
        anyhow::ensure!(
            self.telemetry.telemetry_endpoint.is_none(),
            "this application requires telemetry support to publish snapshots"
        );
        self.start_tracing()
    }

    /// Install the selected subscriber before the deployment starts workers.
    pub(crate) fn start_tracing(&mut self) -> Result<RunnerDiagnostics> {
        let _trace = self
            .trace
            .take()
            .map(crate::tracing_setup::init_with_filter);
        #[cfg(feature = "bounded-tracing")]
        let _capture = self
            .bounded_trace
            .take()
            .map(|records| {
                use crate::tracing_setup::{
                    init_bounded_tracing, BoundedTracingConfig, LevelFilter,
                };
                init_bounded_tracing(BoundedTracingConfig {
                    records: records.get(),
                    level: LevelFilter::TRACE,
                    targets: &[
                        "boomerang::runtime",
                        "boomerang::reaction",
                        "boomerang::replay",
                        "boomerang::coordination",
                    ],
                    ..Default::default()
                })
            })
            .transpose()
            .context("Cannot start bounded tracing")?;

        Ok(RunnerDiagnostics {
            #[cfg(feature = "hosted-telemetry")]
            exporter: None,
            _trace,
            #[cfg(feature = "bounded-tracing")]
            _capture,
        })
    }
}
