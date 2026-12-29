//! Run a live application with CLI options or explicit settings for a test.

mod summary;
#[cfg(feature = "hosted-telemetry")]
mod telemetry;
use crate::RunnerOptions;
use anyhow::{Context, Result};
use boomerang::{
    builder::compiler::LiniLayout,
    runtime::{Pacing, Run},
    CompiledApplication, ConfiguredGraph, RunOptions,
};
use clap::Parser;
use std::{path::PathBuf, time::Duration};

/// Compile and run a Boomerang application.
#[derive(Default, Parser)]
pub struct Runner {
    /// Diagnostics for this run.
    #[command(flatten)]
    diagnostics: RunnerOptions,

    /// Write a Lini diagram. Supply a path to override the default output file.
    #[arg(long, num_args = 0..=1, value_name = "FILE")]
    reaction_graph: Option<Option<PathBuf>>,

    /// Choose auto, expanded, panels or split for --reaction-graph.
    #[arg(long, value_parser = parse_layout, default_value = "auto")]
    reaction_graph_layout: LiniLayout,

    /// Summarize pacing, timers, reaction ranks and connections.
    #[arg(long)]
    print_debug_info: bool,

    /// Advance logical time without waiting for the clock.
    #[arg(long, short)]
    fast_forward: bool,

    /// Override the inclusive execution timeout, for example 250ms or 2s.
    #[arg(long, value_parser = humantime::parse_duration)]
    timeout: Option<Duration>,
}

impl Runner {
    /// Parse command-line options before constructing the application.
    pub fn from_cli() -> Self {
        let mut runner = Self::parse();
        if runner.reaction_graph.is_none()
            && std::env::var("BOOM_REACTION_GRAPH")
                .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        {
            runner.reaction_graph = Some(None);
        }
        runner
    }

    /// Use logical time without parsing command-line arguments or environment variables.
    pub fn logical() -> Self {
        Self {
            fast_forward: true,
            ..Self::default()
        }
    }

    /// Set the application timeout unless the caller already supplied an override.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout.get_or_insert(timeout);
        self
    }

    /// Compile the graph once and execute it with the selected options.
    pub fn run(self, graph: ConfiguredGraph) -> Result<Run> {
        self.run_compiled(graph.compile()?)
    }

    /// Run an application that compiled before its external producers started.
    pub fn run_compiled(self, compiled: CompiledApplication) -> Result<Run> {
        let topology = compiled.topology();
        if let Some(file) = self.reaction_graph {
            let path =
                file.unwrap_or_else(|| diagram_output_path(topology.application_id().as_str()));
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("Cannot create {}", parent.display()))?;
            }
            let diagram = topology.lini_diagram(self.reaction_graph_layout);
            for (alias, source) in diagram.details {
                let detail = path.with_extension(format!("{alias}.lini"));
                std::fs::write(&detail, source)
                    .with_context(|| format!("Cannot write {}", detail.display()))?;
                eprintln!("Wrote {}", detail.display());
            }
            std::fs::write(&path, diagram.main)
                .with_context(|| format!("Cannot write {}", path.display()))?;
            eprintln!("Wrote {}", path.display());
        }
        let options = RunOptions {
            pacing: if self.fast_forward {
                Pacing::Logical
            } else {
                Pacing::Native
            },
            timeout: self.timeout,
            ..Default::default()
        };
        if self.print_debug_info {
            print!("{}", summary::Summary(&compiled, &options));
        }
        #[cfg(feature = "hosted-telemetry")]
        let (compiled, _diagnostics) = telemetry::attach(self.diagnostics, compiled)?;
        #[cfg(not(feature = "hosted-telemetry"))]
        let _diagnostics = self.diagnostics.start()?;
        compiled.run(options)
    }
}

/// Keep CLI parsing outside the compiler.
fn parse_layout(value: &str) -> std::result::Result<LiniLayout, String> {
    match value {
        "auto" => Ok(LiniLayout::Auto),
        "expanded" => Ok(LiniLayout::Expanded),
        "panels" => Ok(LiniLayout::Panels),
        "split" => Ok(LiniLayout::Split),
        _ => Err("Select auto, expanded, panels or split.".into()),
    }
}

/// Keep the default diagram under the caller's working directory.
fn diagram_output_path(name: &str) -> PathBuf {
    let stem: String = name
        .chars()
        .map(|ch| match ch {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '-' | '_' => ch,
            _ => '_',
        })
        .collect();
    PathBuf::from("target/boomerang/diagrams").join(format!("{stem}.lini"))
}

/// Run a configured graph with command-line options and native pacing by default.
pub fn run(graph: ConfiguredGraph) -> Result<Run> {
    Runner::from_cli().run(graph)
}
