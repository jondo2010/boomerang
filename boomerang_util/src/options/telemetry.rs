//! Start one hosted exporter for the scheduler sources of a process.
use super::{RunnerDiagnostics, RunnerOptions};
use crate::telemetry::{decode_run_id, TelemetryExporter};
use anyhow::{Context, Result};
use boomerang_telemetry::{SourceIdentity, TelemetryIdentity};
use std::{net::SocketAddr, num::NonZeroU64, time::Duration};

/// Read the environment only when the caller parses the CLI.
#[derive(Default, clap::Args)]
pub(super) struct Options {
    /// Send scheduler snapshots to this UDP address.
    #[arg(
        long,
        env = "BOOMERANG_TELEMETRY_ENDPOINT",
        requires = "telemetry_run_id",
        value_name = "IP:PORT"
    )]
    telemetry_endpoint: Option<SocketAddr>,

    /// Identify this run with 32 hexadecimal digits.
    #[arg(long, env = "BOOMERANG_TELEMETRY_RUN_ID", value_parser = decode_run_id, value_name = "HEX")]
    telemetry_run_id: Option<[u8; 16]>,

    /// Sample the scheduler at this interval in milliseconds. The default is 100 ms.
    #[arg(long, env = "BOOMERANG_TELEMETRY_PERIOD_MS", value_name = "MS")]
    telemetry_period_ms: Option<NonZeroU64>,
}

impl Options {
    /// Reject explicit options when the application supplies no scheduler sources.
    pub(super) fn require_disabled(&self) -> Result<()> {
        for (selected, name) in [
            (self.telemetry_endpoint.is_some(), "--telemetry-endpoint"),
            (self.telemetry_run_id.is_some(), "--telemetry-run-id"),
            (self.telemetry_period_ms.is_some(), "--telemetry-period-ms"),
        ] {
            anyhow::ensure!(!selected, "{name} requires scheduler telemetry support");
        }
        Ok(())
    }
}

impl RunnerOptions {
    /// Start diagnostics for a process with one or more scheduler sources.
    /// Compute the artifact identity only when the user selects an endpoint.
    pub fn start_with_telemetry(
        mut self,
        artifact_id: impl FnOnce() -> std::io::Result<[u8; 32]>,
        process_id: &'static str,
        process_incarnation: u64,
        sources: impl IntoIterator<Item = SourceIdentity<'static>>,
    ) -> Result<RunnerDiagnostics> {
        let Some(endpoint) = self.telemetry.telemetry_endpoint else {
            return self.start_tracing();
        };
        let run_id = self
            .telemetry
            .telemetry_run_id
            .context("Missing telemetry run ID")?;
        let period = self
            .telemetry
            .telemetry_period_ms
            .map_or(100, NonZeroU64::get);
        let artifact_id = artifact_id()?;
        let identities = sources.into_iter().map(|source| TelemetryIdentity {
            run_id,
            artifact_id,
            process_id,
            process_incarnation,
            source,
        });
        let mut diagnostics = self.start_tracing()?;
        diagnostics.exporter = Some(
            TelemetryExporter::start(identities, endpoint, Duration::from_millis(period))
                .context("Cannot start telemetry exporter")?,
        );
        Ok(diagnostics)
    }
}

impl RunnerDiagnostics {
    /// Return the handles in source order when publication is active.
    pub fn observation_handles<const N: usize>(
        &self,
    ) -> Result<Option<[boomerang_runtime_types::observation::ObservationHandle; N]>> {
        self.exporter
            .as_ref()
            .map(|exporter| {
                exporter
                    .observation_handles()
                    .try_into()
                    .map_err(|_| anyhow::anyhow!("expected {N} scheduler sources"))
            })
            .transpose()
    }
}
