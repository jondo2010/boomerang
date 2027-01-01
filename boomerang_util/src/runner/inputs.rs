//! Select recorded inputs independently of application-specific settings.
use super::RunnerCli;
use anyhow::{ensure, Result};
use boomerang::{
    replay::{Compression, Mcap},
    runtime::Run,
    Deployment, InputMode, InputProfile, InputProfiles, PreparedInputs,
};
use clap::Parser;
use facet::Facet;
use std::path::PathBuf;

/// Parse an exact positive byte count without rounding.
fn record_limit(text: &str) -> Result<u64, String> {
    let split = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let scale = match unit {
        "" => 1,
        "KiB" => 1 << 10,
        "MiB" => 1 << 20,
        "GiB" => 1 << 30,
        _ => return Err("expected bytes, KiB, MiB or GiB".into()),
    };
    number
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(scale))
        .filter(|n| *n > 0)
        .ok_or_else(|| "record limit must be a positive u64 byte count".into())
}

/// Execution options for applications with a declared input boundary.
#[derive(Parser)]
pub struct InputRunnerCli {
    /// Standard execution and tracing options.
    #[command(flatten)]
    pub runner: RunnerCli,
    /// Select a named replay boundary.
    #[arg(long, requires = "replay")]
    profile: Option<String>,
    /// Limit the final file size in bytes, KiB, MiB or GiB.
    #[arg(long,requires="record",value_parser=record_limit)]
    record_limit: Option<u64>,
    /// Compress each MCAP chunk. The default is none.
    #[arg(long,requires="record",value_parser=["none","zstd"])]
    compression: Option<String>,
    /// Save the declared deliveries and reference evidence to MCAP.
    #[arg(long, conflicts_with_all = ["replay", "timeout", "reaction_graph", "fast_forward"])]
    record: Option<PathBuf>,
    /// Deliver recorded inputs at their original logical tags.
    #[arg(long, conflicts_with_all = ["timeout", "reaction_graph", "fast_forward"])]
    replay: Option<PathBuf>,
}

/// A validated selection that owns diagnostics until execution completes.
pub struct InputSession<'a, C> {
    /// Shared execution options.
    runner: RunnerCli,
    /// Effective settings and indexed providers.
    inputs: PreparedInputs<'a, C>,
    /// Keep trace sinks open through worker shutdown.
    _diagnostics: crate::RunnerDiagnostics,
}

impl InputRunnerCli {
    /// Check the recording before the caller opens devices or loads models.
    pub fn prepare_inputs<C: Facet<'static> + Clone>(
        self,
        profile: InputProfile<'_, C>,
        config: C,
    ) -> Result<InputSession<'_, C>> {
        self.prepare_profiles(InputProfiles::new("default", profile), config)
    }
    /// Read the requested profile before deciding which device options apply.
    pub fn profile(&self) -> Option<&str> {
        self.profile.as_deref()
    }

    /// Resolve recording policy and named replay before binding devices.
    pub fn prepare_profiles<C: Facet<'static> + Clone>(
        mut self,
        profiles: InputProfiles<'_, C>,
        config: C,
    ) -> Result<InputSession<'_, C>> {
        let diagnostics = self.runner.start_tracing()?;
        let mode = match (self.record, self.replay) {
            (None, None) => InputMode::Direct,
            (Some(path), None) => {
                let mut destination = Mcap::create(path)?;
                if let Some(limit) = self.record_limit {
                    destination = destination.file_bytes(limit);
                }
                if self.compression.as_deref() == Some("zstd") {
                    destination = destination.compression(Compression::Zstd);
                }
                InputMode::Destination(destination)
            }
            (None, Some(path)) => InputMode::Replay(path),
            (Some(_), Some(_)) => anyhow::bail!("select either recording or playback"),
        };
        ensure!(
            matches!(mode, InputMode::Direct) || !self.runner.graph_only(),
            "recording and playback require execution"
        );
        let playback = matches!(mode, InputMode::Replay(_));
        let inputs = profiles.prepare(mode, self.profile.as_deref(), config)?;
        if playback {
            println!("Replay profile {}", inputs.profile());
        }
        if inputs.isolated() {
            self.runner.runner.fast_forward = true;
        }
        Ok(InputSession {
            runner: self.runner,
            inputs,
            _diagnostics: diagnostics,
        })
    }
}

impl<C: Facet<'static>> InputSession<'_, C> {
    /// True for logical verification without devices.
    pub fn isolated(&self) -> bool {
        self.inputs.isolated()
    }
    /// Resolved input profile.
    pub fn profile(&self) -> &str {
        self.inputs.profile()
    }
    /// Skip runtime devices for diagram export.
    pub fn graph_only(&self) -> bool {
        self.runner.graph_only()
    }

    /// Read the validated settings before binding components.
    pub fn config(&self) -> &C {
        self.inputs.config()
    }

    /// Run the selected deployment or export its graph.
    pub fn run(self, deployment: Deployment<'_>) -> Result<Option<Run>> {
        let compiled = self.inputs.compile(deployment)?;
        let run = self.runner.execute(compiled)?;
        if let Some(run) = &run {
            if let Some(report) = run.replay_report() {
                if let Some(diff) = report.first_difference() {
                    anyhow::bail!("{diff}");
                }
                ensure!(
                    report.stop == Some(boomerang::ReplayStop::Shutdown),
                    "incomplete replay: {report}"
                );
                for (point, n) in &report.matched {
                    println!("Verified {point}={n}");
                }
                println!("Verified graceful shutdown at {:?}", report.horizon);
            }
            if let Some(report) = run.recording_report() {
                println!("{report}");
            }
            if let Some(report) = run.delivery_report() {
                println!("Deterministic replay covers recorded deliveries at their original logical tags. Physical inputs or outputs preclude full-system determinism.");
                for (port, count) in report.streams() {
                    println!("Delivered {port}={count}");
                }
            }
        }
        Ok(run)
    }
}
