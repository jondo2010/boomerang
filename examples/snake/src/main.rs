//! Cargo-native terminal Snake application.
//!
//! Run `cargo run -p snake-app` from the repository root in an interactive terminal.
//! Use the arrow keys to turn. Use Ctrl-C to stop the game.
//!
//! # Host compilation
//!
//! The build script and executable use the same typed reactors.
//! The build script sets storage bounds and placement before code generation.
//! Only the executable enables the input worker and binds native endpoints.
//! The target dependency graph excludes the builder and code generator.
//!
//! # Topology and execution policy
//!
//! One local `host` Federate contains separate `keyboard` and `snake` placement groups.
//! The keyboard sends typed key events to the game.
//! Its `ready` output starts rendering and game pacing after raw terminal initialization.
//!
//! The executable uses native pacing on two deployment workers.
//! The existing source-free keyboard action uses ordinary delivery without an added physical-input source policy.
//! Explicit logical actions preserve the game clock and food timer.
//!
//! Ctrl-C requests shutdown. The application stops the polling worker.
//! It joins the worker thread. It restores terminal mode.
//!
//! # Diagnostics
//!
//! Use `--trace` for reaction events or `--bounded-trace` for a capture at shutdown.
//! Redirect stderr to a file to keep diagnostics off the game display.
//!

//! # Optional telemetry
//!
//! Enable the `telemetry` feature to publish scheduler observations through the hosted UDP exporter.
//! Set `BOOMERANG_TELEMETRY_ENDPOINT` to the monitor socket address to enable publication.
//! Supply a fresh `BOOMERANG_TELEMETRY_RUN_ID` with exactly 32 hexadecimal digits for each session.
//! `BOOMERANG_TELEMETRY_PERIOD_MS` sets a positive sampling interval. The default is 100 milliseconds.
//! Without an endpoint, the application starts no exporter and attaches no observation handles.
//!
//! ```sh
//! BOOMERANG_TELEMETRY_ENDPOINT=127.0.0.1:9000 \
//! BOOMERANG_TELEMETRY_RUN_ID=0123456789abcdef0123456789abcdef \
//! cargo run -p snake-app --features telemetry
//! ```
//!
//! Replace the example run ID for each session. The demo script creates a fresh ID automatically.
//! Each Enclave supplies one source in the `host` Federate and process.
//! The single process uses incarnation zero within its unique run.
//! The artifact ID hashes the embedded generated Rust definitions for telemetry grouping.
//! This ID provides no payload-compatibility or coordination guarantee.
//! UDP publication is best effort. The exporter repeats snapshots without a receiver-readiness handshake.
//! The exporter guard remains alive through execution. Its destructor publishes final snapshots and joins its worker.
//!
//! # Limits and regression coverage
//!
//! Food placement uses a runtime random source. This terminal example does not provide deterministic replay.
//! The executable regression requires Unix pseudo-terminals and Python 3.
//! It checks game readiness, an arrow-key turn, finite Ctrl-C shutdown, score output, and terminal-attribute restoration.
//! With `telemetry`, the regression also checks both UDP sources, scheduler activity, and final stopped snapshots.
//! Non-Unix hosts do not run the pseudo-terminal regression.

//!
//! ## Feature flags
#![doc = document_features::document_features!()]

use boomerang_hosted::{DeploymentRunner, ExecutionOptions, NativeClock, NativeLeaseStorage};
use boomerang_runtime::{
    error::{AdmissionError, ExecutionError},
    execution::{
        deployment::PrepareDeployment,
        input::InputError,
        setup::{ExecutionProfile, Pacing},
    },
    sched::lifecycle::StopRequest,
    time::ExecutionEpoch,
};
use snake_game::game;
use snake_keyboard::keyboard;
use std::time::Duration;
#[allow(dead_code, irrefutable_let_patterns)]
mod generated {
    include!(concat!(env!("OUT_DIR"), "/boomerang.rs"));
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let options = boomerang_util::RunnerOptions::from_cli();
    #[cfg(not(feature = "telemetry"))]
    let _diagnostics = options.start()?;
    let epoch = ExecutionEpoch(1);
    let parts = generated::DeploymentParts::<NativeLeaseStorage<32>>::prepare(ExecutionProfile {
        epoch,
        pacing: Pacing::Native,
        physical_mapping: true,
        allow_execute_late: false,
    })?;
    #[cfg(feature = "telemetry")]
    let diagnostics = options.start_with_telemetry(
        || Ok(*blake3::hash(include_bytes!(concat!(env!("OUT_DIR"), "/boomerang.rs"))).as_bytes()),
        "host",
        0,
        ["keyboard", "snake"]
            .into_iter()
            .map(|id| boomerang_telemetry::SourceIdentity {
                role: boomerang_telemetry::SourceRole::Federate,
                federate_id: Some("host"),
                enclave_id: Some(id),
            }),
    )?;
    #[cfg(feature = "telemetry")]
    let parts = {
        let mut parts = parts;
        if let Some([keyboard, snake]) = diagnostics.observation_handles()? {
            parts.keyboard.execution_resources.observe(keyboard.into());
            parts.snake.execution_resources.observe(snake.into());
        }
        parts
    };
    let mut runner = DeploymentRunner::new(ExecutionOptions {
        launcher: std::sync::Arc::new(snake_keyboard::SnakeLauncher),
        ..Default::default()
    });
    let mut inputs = runner.add_prepared_deployment(parts, NativeClock::new(epoch))?;
    let control = runner.handle();
    let mut terminal = snake_keyboard::KeyboardInput::start(
        move |key| {
            if !inputs.is_ready() {
                return false;
            }
            match inputs.submit_keyboard_action_Keyboard_2fkey_5fpress(snake_keyboard::Key(key)) {
                Ok(()) => true,
                Err(rejection) => !matches!(
                    rejection.cause,
                    InputError::Admission(AdmissionError::Capacity)
                        | InputError::Payload(ExecutionError::Capacity { .. })
                ),
            }
        },
        move || {
            !matches!(
                control.stop(StopRequest::Graceful {
                    delay: Duration::ZERO
                }),
                Err(ExecutionError::Capacity { .. })
            )
        },
    )?;
    let report = runner.run();
    terminal.stop();
    if let Some(failure) = report.failure {
        return Err(failure.as_ref().clone().into());
    }
    for (id, worker) in report.workers {
        if !worker.joined {
            return Err(format!("worker did not join: {}", id.as_str()).into());
        }
    }
    Ok(())
}
