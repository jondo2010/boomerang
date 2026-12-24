//! Cargo-native terminal keyboard and arrow display demo.
//!
//! Run `cargo run -p snake-keyboard-app` from the repository root in an interactive terminal.
//! Press an arrow key to display its arrow. Press Ctrl-C to stop the application.
//!
//! # Host compilation
//!
//! The build script and executable use the same typed reactors.
//! The build script sets storage bounds and placement before code generation.
//! Only the executable enables the input worker and binds native endpoints.
//! The target dependency graph excludes the builder and code generator.
//!
//! # Runtime
//!
//! The executable links the `snake-keyboard` payload and the compiled runtime.
//! Its target dependencies exclude the builder, code generator, and game payload.
//! The checked-in main executes the generated Federate with native pacing.
//! The existing source-free keyboard action uses ordinary delivery without an added physical-input source policy.
//! The keyboard worker enables raw terminal mode and sends key events to the display.
//! Ctrl-C requests shutdown. The application stops the worker and joins its thread.
//! The terminal guard restores terminal mode during teardown.
//!
//! Interactive verification is manual. Check all four arrow keys and Ctrl-C shutdown in a terminal.
//! Confirm that normal terminal input resumes after shutdown.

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
use snake_keyboard::{display, keyboard};
use std::time::Duration;
#[allow(dead_code, irrefutable_let_patterns)]
mod generated {
    include!(concat!(env!("OUT_DIR"), "/boomerang.rs"));
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let epoch = ExecutionEpoch(1);
    let parts = generated::DeploymentParts::<NativeLeaseStorage<32>>::prepare(ExecutionProfile {
        epoch,
        pacing: Pacing::Native,
        physical_mapping: true,
        allow_execute_late: false,
    })?;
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
