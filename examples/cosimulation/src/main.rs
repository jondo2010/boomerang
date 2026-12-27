//! The host owns the plant, the clock, and the exchange schedule.
use boomerang::prelude::Tag;
use boomerang_hosted::{
    ClockDomainId, DeploymentRunner, ManualClock, NativeLeaseStorage, OutputObserver,
    TerminalStatus,
};
use boomerang_runtime::{
    execution::{
        deployment::{PrepareDeployment, WithStateFactories},
        setup::{ExecutionProfile, Pacing},
    },
    sched::lifecycle::StopRequest,
    time::{ExecutionEpoch, ProgressBound},
};
use components::{Actuator, DELAY_NS};
use std::{
    sync::mpsc::{sync_channel, Receiver},
    time::{Duration, Instant},
};

mod components;
#[allow(dead_code, irrefutable_let_patterns)]
mod generated {
    include!(concat!(env!("OUT_DIR"), "/plant.rs"));
}

type Error = Box<dyn std::error::Error>;
const TIMEOUT: Duration = Duration::from_secs(5);

// ANCHOR: exchange
fn simulate(
    clock: &mut ManualClock,
    mut submit_measurement: impl FnMut(i32) -> Result<(), Error>,
    actuators: [OutputObserver; 2],
    commands: Receiver<(Tag, i32)>,
    fail_clock: bool,
) -> Result<(), Error> {
    let mut position = 0;
    for ms in [10, 20, 30] {
        // The only producer submits the plant position while the clock is stationary.
        let acquired = Duration::from_millis(ms);
        clock.advance_to(acquired)?;
        submit_measurement(position)?;

        // This plant has one input delay and no intermediate timers.
        let horizon = acquired + Duration::from_nanos(DELAY_NS);
        println!("acquired {ms} ms -> logical {} ms", horizon.as_millis());
        let bound = ProgressBound::ThroughTime(horizon);
        let left = actuators[0].request(bound)?;
        let right = actuators[1].request(bound)?;
        if fail_clock {
            clock.fail();
        } else {
            clock.advance_to(horizon)?;
        }
        left.wait_timeout(TIMEOUT)?;
        right.wait_timeout(TIMEOUT)?;

        // Both actuators have finished. An empty channel now proves that no command is due.
        let mut count = 0;
        for (tag, displacement) in commands.try_iter() {
            if tag.offset() != horizon {
                return Err(format!("unexpected command at {tag:?}").into());
            }
            position += displacement;
            count += 1;
        }
        println!(
            "closed {} ms: {count} commands, position {position}",
            horizon.as_millis()
        );
    }
    Ok(())
}
// ANCHOR_END: exchange

fn main() -> Result<(), Error> {
    let mode = std::env::var("BOOMERANG_COSIMULATION_MODE").unwrap_or_else(|_| "success".into());
    let capacity = match mode.as_str() {
        "success" | "clock-failure" => 2,
        "effect-failure" => 1, // The second nonblocking enqueue must fail.
        _ => return Err(format!("unknown simulation mode: {mode}").into()),
    };
    let parts = generated::DeploymentParts::<NativeLeaseStorage<64>>::prepare(ExecutionProfile {
        epoch: ExecutionEpoch(1),
        pacing: Pacing::Native,
        physical_mapping: true,
        allow_execute_late: false,
    })?;
    let (left, commands) = sync_channel(capacity);
    let right = left.clone();
    let parts = parts.with_state_factories(generated::StateFactories {
        state_controller: generated::StateFactories::default().state_controller,
        state_left: move |()| Ok(Actuator(left)),
        state_right: move |()| Ok(Actuator(right)),
    });
    let mut deployment = DeploymentRunner::new(Default::default());
    let (source, mut clock) = ManualClock::new(ClockDomainId(7));
    let mut inputs = deployment.add_prepared_deployment(parts, source)?;
    let actuators = [
        deployment.output_observer_by_name("left")?,
        deployment.output_observer_by_name("right")?,
    ];
    let control = deployment.handle();
    let execution = std::thread::spawn(move || deployment.run());

    let result = (|| -> Result<(), Error> {
        let started = Instant::now();
        while !inputs.is_ready() {
            if started.elapsed() >= TIMEOUT || !matches!(control.status(), TerminalStatus::Pending)
            {
                return Err("deployment did not start".into());
            }
            std::thread::yield_now();
        }
        let measure = |position| {
            inputs
                .submit_controller_action_Controller_2fmeasurement(position)
                .map_err(|e| format!("measurement rejected: {:?}", e.cause).into())
        };
        simulate(
            &mut clock,
            measure,
            actuators,
            commands,
            mode == "clock-failure",
        )?;
        control.stop(StopRequest::Graceful {
            delay: Duration::ZERO,
        })?;
        Ok(())
    })();
    if result.is_err() {
        let _ = control.stop(StopRequest::Abort);
    }
    let report = execution.join().map_err(|_| "coordinator panicked")?;
    result?;
    if let Some(failure) = report.failure {
        return Err(failure.as_ref().clone().into());
    }
    if report
        .workers
        .values()
        .any(|w| !w.joined || !w.execution.is_graceful())
    {
        return Err("incomplete worker shutdown".into());
    }
    Ok(())
}
