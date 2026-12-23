//! The aggregate API executes Source and Sink after build-time partitioning places both in one Enclave.
//!
//! A zero-capacity platform lease policy proves that local ports require no boundary pool.
//! Authored factories and input method names match the multi-Enclave application.

use crate::{consumer, generated, producer, SourceState};
use boomerang_hosted::{DeploymentRunner, ExecutionOptions, NativeClock, NativeLeaseStorage};
use boomerang_runtime::execution::deployment::{PrepareDeployment, WithStateFactories};
use boomerang_runtime::{
    execution::setup::{ExecutionProfile, Pacing},
    sched::{lifecycle::IdlePolicy, machine::Terminal},
    time::ExecutionEpoch,
};
use std::sync::{Arc, Mutex};

pub fn trace() {
    let profile = ExecutionProfile {
        epoch: ExecutionEpoch(73),
        pacing: Pacing::Logical,
        physical_mapping: true,
        allow_execute_late: false,
    };
    let parts = generated::DeploymentParts::<NativeLeaseStorage<0>>::prepare(profile).unwrap();
    let values = Arc::new(Mutex::new(Vec::new()));
    let recorded = values.clone();
    let parts = parts.with_state_factories(generated::StateFactories {
        state_source: || producer::SourceState {
            state: SourceState {
                on_start: Box::new(|| {}),
            },
        },
        state_sink: move || consumer::SinkState {
            state: crate::SinkState {
                on_receive: Box::new(move |_, value| recorded.lock().unwrap().push(value.0)),
            },
        },
    });
    let mut runner = DeploymentRunner::new(ExecutionOptions {
        idle: IdlePolicy::StopWhenIdle,
        ..Default::default()
    });
    let mut inputs = runner
        .add_prepared_deployment(parts, NativeClock::new(profile.epoch))
        .unwrap();
    assert!(!inputs.is_ready());
    let rejected = inputs.submit_source_action_Source_2fnative(91).unwrap_err();
    assert_eq!(rejected.value, 91);
    let report = runner.run();
    assert!(report.failure.is_none(), "{report:?}");
    assert_eq!(report.workers.len(), 1);
    assert!(report.workers.values().all(|worker| worker.joined
        && worker.execution.cleanup_complete
        && worker.execution.terminal == Some(Terminal::Idle)));
    assert_eq!(*values.lock().unwrap(), [7, 8]);
    println!("MULTI_OK single_enclave deliveries=2 joined=1 lease_capacity=0");
}

#[test]
fn generated_aggregate_executes_one_enclave_without_route_pools() {
    trace();
}

#[test]
fn generated_worker_preserves_input_order_under_sustained_backpressure() {
    use boomerang_runtime::{
        error::AdmissionError, execution::input::InputError, sched::lifecycle::StopRequest,
    };
    use std::{
        sync::mpsc,
        time::{Duration, Instant},
    };

    const FIRST: u32 = 100;
    const END: u32 = FIRST + 128;
    const TIMEOUT: Duration = Duration::from_secs(10);
    let profile = crate::profile();
    let (entered, startup) = mpsc::channel();
    let (resume, hold) = mpsc::channel();
    let (record, received) = mpsc::channel();
    let parts = generated::DeploymentParts::<NativeLeaseStorage<0>>::prepare(profile)
        .unwrap()
        .with_state_factories(generated::StateFactories {
            state_source: move || producer::SourceState {
                state: SourceState {
                    on_start: Box::new(move || {
                        entered.send(()).unwrap();
                        hold.recv_timeout(TIMEOUT).unwrap();
                    }),
                },
            },
            state_sink: move || consumer::SinkState {
                state: crate::SinkState {
                    on_receive: Box::new(move |_, value| {
                        if value.0 >= FIRST {
                            record.send(value.0).unwrap();
                        }
                    }),
                },
            },
        });
    let mut runner = DeploymentRunner::new(ExecutionOptions::default());
    let mut inputs = runner
        .add_prepared_deployment(parts, NativeClock::new(profile.epoch))
        .unwrap();
    let control = runner.handle();
    let worker = std::thread::spawn(move || runner.run());
    startup.recv_timeout(TIMEOUT).unwrap();
    assert!(inputs.is_ready());

    let mut next = FIRST;
    while next < END {
        match inputs.submit_source_action_Source_2fnative(next) {
            Ok(()) => next += 1,
            Err(rejected) => {
                assert_eq!(
                    rejected.cause,
                    InputError::Admission(AdmissionError::Capacity)
                );
                assert_eq!(rejected.value, next);
                break;
            }
        }
    }
    assert!(
        next > FIRST && next < END,
        "held worker must exhaust bounded input storage"
    );
    resume.send(()).unwrap();

    let deadline = Instant::now() + TIMEOUT;
    while next < END {
        match inputs.submit_source_action_Source_2fnative(next) {
            Ok(()) => next += 1,
            Err(rejected) => {
                assert_eq!(
                    rejected.cause,
                    InputError::Admission(AdmissionError::Capacity)
                );
                assert_eq!(rejected.value, next);
                assert!(
                    Instant::now() < deadline,
                    "worker did not resume input progress"
                );
                std::thread::yield_now();
            }
        }
    }
    for value in FIRST..END {
        assert_eq!(received.recv_timeout(TIMEOUT).unwrap(), value);
    }
    control
        .stop(StopRequest::Graceful {
            delay: Duration::ZERO,
        })
        .unwrap();
    let report = worker.join().unwrap();
    assert!(report.failure.is_none(), "{report:?}");
    assert!(report.workers.values().all(|worker| worker.joined
        && worker.execution.cleanup_complete
        && worker.execution.terminal == Some(Terminal::Graceful)));
    assert!(received.try_recv().is_err());
}
