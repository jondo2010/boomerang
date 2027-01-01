//! Run a runtime-compiled or generated application with CLI options or explicit settings for a test.

#[cfg(feature = "generated-runner")]
mod generated;
#[cfg(feature = "recorded-inputs")]
mod inputs;
#[cfg(feature = "recorded-inputs")]
pub use inputs::{InputRunnerCli, InputSession};
#[cfg(feature = "runner")]
mod summary;
#[cfg(all(feature = "runner", feature = "hosted-telemetry"))]
mod telemetry;
use crate::RunnerOptions;
#[cfg(feature = "runner")]
use anyhow::Context;
use anyhow::Result;
#[cfg(feature = "runner")]
use boomerang::{
    builder::compiler::LiniLayout,
    runtime::{Pacing, Run},
    CompiledApplication, ConfiguredTopology, RunOptions,
};
use clap::Parser;
use std::{path::PathBuf, time::Duration};

/// Compile and run a Boomerang application.
#[derive(Default, Parser)]
pub struct Runner {
    /// Diagnostics for this run.
    #[command(flatten)]
    diagnostics: RunnerOptions,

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

/// Parse layout requests even when generated execution can only reject them.
#[derive(Clone, Copy, clap::ValueEnum)]
enum GraphLayout {
    Auto,
    Expanded,
    Panels,
    Split,
}

/// Command-line selection between diagram export and execution.
#[derive(Parser)]
pub struct RunnerCli {
    #[command(flatten)]
    runner: Runner,

    /// Write a Lini diagram and exit without running the application. Supply a path to override the default output file.
    #[arg(long, num_args = 0..=1, value_name = "FILE")]
    reaction_graph: Option<Option<PathBuf>>,

    /// Choose auto, expanded, panels or split for --reaction-graph.
    #[arg(long, value_enum)]
    reaction_graph_layout: Option<GraphLayout>,
}

impl RunnerCli {
    /// Start the selected trace before source loading and compilation.
    /// Keep the guard through error handling and completion. The compiled runner
    /// still owns telemetry setup and does not restart this trace.
    pub fn start_tracing(&mut self) -> Result<crate::RunnerDiagnostics> {
        self.runner.diagnostics.start_tracing()
    }

    /// Check for logical pacing before opening native devices.
    pub fn is_fast_forward(&self) -> bool {
        self.runner.fast_forward
    }

    /// Check before loading resources that only execution needs.
    pub fn graph_only(&self) -> bool {
        self.reaction_graph.is_some()
            || std::env::var("BOOM_REACTION_GRAPH")
                .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    }

    /// Supply a default timeout unless the command line overrides it.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.runner = self.runner.with_timeout(timeout);
        self
    }
}

#[cfg(feature = "runner")]
impl RunnerCli {
    /// Compile a deployment. Diagram export returns no execution state.
    pub fn run(self, deployment: boomerang::Deployment<'_>) -> Result<Option<Run>> {
        self.execute(deployment.compile()?)
    }

    /// Return the run when the command executes the compiled schedule.
    fn execute(self, compiled: CompiledApplication) -> Result<Option<Run>> {
        let mut completed = None;
        self.dispatch_compiled(compiled, |runner, compiled| {
            completed = Some(runner.run_compiled(compiled)?);
            Ok(())
        })?;
        Ok(completed)
    }

    /// Export the topology or run the graph and pass its final state to the caller.
    pub fn dispatch(
        self,
        graph: ConfiguredTopology,
        complete: impl FnOnce(Run) -> Result<()>,
    ) -> Result<()> {
        self.dispatch_compiled(graph.compile()?, |runner, compiled| {
            complete(runner.run_compiled(compiled)?)
        })
    }

    /// Start external producers inside the callback so export never starts them.
    pub fn dispatch_compiled(
        self,
        compiled: CompiledApplication,
        execute: impl FnOnce(Runner, CompiledApplication) -> Result<()>,
    ) -> Result<()> {
        if self.graph_only() {
            let topology = compiled.topology();
            let path = self
                .reaction_graph
                .flatten()
                .unwrap_or_else(|| diagram_output_path(topology.application_id().as_str()));
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("Cannot create {}", parent.display()))?;
            }
            let diagram = topology.lini_diagram(
                self.reaction_graph_layout
                    .map(Into::into)
                    .unwrap_or_default(),
            );
            for (alias, source) in diagram.details {
                let detail = path.with_extension(format!("{alias}.lini"));
                std::fs::write(&detail, source)
                    .with_context(|| format!("Cannot write {}", detail.display()))?;
                eprintln!("Wrote {}", detail.display());
            }
            std::fs::write(&path, diagram.main)
                .with_context(|| format!("Cannot write {}", path.display()))?;
            eprintln!("Wrote {}", path.display());
            Ok(())
        } else {
            execute(self.runner, compiled)
        }
    }
}

impl Runner {
    /// Parse the command line before constructing the application.
    pub fn from_cli() -> RunnerCli {
        RunnerCli::parse()
    }

    /// Use logical time without parsing command-line arguments or environment variables.
    pub fn logical() -> Self {
        Self {
            fast_forward: true,
            ..Self::default()
        }
    }

    /// Advance logical time without wall-clock waits. Preserve all diagnostics and limits.
    pub fn with_logical_pacing(mut self) -> Self {
        self.fast_forward = true;
        self
    }

    /// Set the application timeout unless the caller already supplied an override.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout.get_or_insert(timeout);
        self
    }
}

#[cfg(feature = "runner")]
impl Runner {
    /// Compile the graph once and execute it with the selected options.
    pub fn run(self, graph: ConfiguredTopology) -> Result<Run> {
        self.run_compiled(graph.compile()?)
    }

    /// Run an application that compiled before its external producers started.
    pub fn run_compiled(self, compiled: CompiledApplication) -> Result<Run> {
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

#[cfg(feature = "runner")]
impl From<GraphLayout> for LiniLayout {
    fn from(value: GraphLayout) -> Self {
        match value {
            GraphLayout::Auto => Self::Auto,
            GraphLayout::Expanded => Self::Expanded,
            GraphLayout::Panels => Self::Panels,
            GraphLayout::Split => Self::Split,
        }
    }
}

#[cfg(feature = "runner")]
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

#[cfg(feature = "runner")]
/// Export or run a configured graph according to the command line.
pub fn run(graph: ConfiguredTopology) -> Result<()> {
    Runner::from_cli().dispatch(graph, |_| Ok(()))
}
