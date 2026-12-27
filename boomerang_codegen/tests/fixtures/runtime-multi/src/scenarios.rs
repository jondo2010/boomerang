//! Real authored callbacks exercise generated ownership, startup, input, and failure contracts.
use crate::{
    application::{self, Leases},
    consumer, generated, producer, SinkState, SourceState, DROPS,
};
use boomerang_hosted::{JoinedReport, NativeClock, TerminalStatus};
use boomerang_runtime::execution::deployment::PrepareDeployment;
use boomerang_runtime::{
    error::ExecutionError,
    execution::{application::IngressEnclave, setup::ExecutionProfile, timing::Clock},
    sched::{lifecycle::StopRequest, machine::Terminal},
    time::{ClockSample, Tag},
};
use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc, Arc,
    },
    time::Duration,
};
static SCENARIOS: std::sync::Mutex<()> = std::sync::Mutex::new(());
const TIMEOUT: Duration = Duration::from_secs(10);
struct FutureCapture(ClockSample);
impl Clock for FutureCapture {
    fn sample(&mut self) -> Result<ClockSample, ExecutionError> {
        Ok(self.0)
    }
}

fn assert_joined(report: &JoinedReport, failed: bool) {
    assert_eq!(report.failure.is_some(), failed, "{report:?}");
    assert_eq!(report.workers.len(), 2);
    assert!(
        report
            .workers
            .values()
            .all(|row| row.joined && row.execution.cleanup_complete),
        "{report:?}"
    );
    assert!(
        report.workers.values().all(|row| if failed {
            matches!(row.execution.terminal, Some(Terminal::Failed(_)))
        } else {
            row.execution.terminal == Some(Terminal::Graceful)
        }),
        "{report:?}"
    );
}

/// Both factories finish before the first reaction; native input retains the authored payload type.
pub fn trace() {
    let _scenario = SCENARIOS.lock().unwrap();
    let initial_drops = DROPS.load(Ordering::SeqCst);
    let (factory_entered, entered) = mpsc::channel();
    let (release_factory, held_factory) = mpsc::channel();
    let (initialized, ready) = mpsc::channel();
    let (started, starts) = mpsc::channel();
    let (record, received) = mpsc::channel();
    let (builder, mut inputs, _clock) = application::assemble(
        move || {
            initialized.send(()).unwrap();
            producer::SourceState {
                state: SourceState {
                    on_start: Box::new(move || started.send(()).unwrap()),
                },
            }
        },
        move || {
            factory_entered.send(()).unwrap();
            held_factory.recv_timeout(TIMEOUT).unwrap();
            consumer::SinkState {
                state: SinkState {
                    on_receive: Box::new(move |tag, value| record.send((tag, value.0)).unwrap()),
                },
            }
        },
    )
    .unwrap();
    let control = builder.handle();
    let execution = std::thread::spawn(move || builder.run());
    entered.recv_timeout(TIMEOUT).unwrap();
    ready.recv_timeout(TIMEOUT).unwrap();
    assert!(matches!(starts.try_recv(), Err(mpsc::TryRecvError::Empty)));
    assert!(!inputs.is_ready());
    release_factory.send(()).unwrap();
    starts.recv_timeout(TIMEOUT).unwrap();
    let (tag, value) = received.recv_timeout(TIMEOUT).unwrap();
    assert_eq!(value, 7);
    if !cfg!(feature = "physical-route") {
        assert_eq!(
            tag,
            Tag::new(
                Duration::from_nanos(if cfg!(feature = "delayed") { 11 } else { 0 }),
                0
            )
        );
    }
    let microsteps = !cfg!(feature = "delayed") && !cfg!(feature = "physical-route");
    if microsteps {
        assert_eq!(
            received.recv_timeout(TIMEOUT).unwrap(),
            (Tag::new(Duration::ZERO, 1), 8)
        );
    }
    assert!(inputs.is_ready());
    inputs.submit_source_action_Source_2fnative(33).unwrap();
    let (native_tag, value) = received
        .recv_timeout(TIMEOUT)
        .unwrap_or_else(|error| panic!("native receive: {error:?}; status={:?}", control.status()));
    assert_eq!(value, 33);
    assert!(native_tag > tag);
    control
        .stop(StopRequest::Graceful {
            delay: Duration::ZERO,
        })
        .unwrap();
    let report = execution.join().unwrap();
    assert_joined(&report, false);
    drop(inputs);
    let payloads = if microsteps { 3 } else { 2 };
    assert_eq!(DROPS.load(Ordering::SeqCst) - initial_drops, payloads);
    println!("MULTI_OK trace startup_barrier=true native=33 routes={payloads} joined=2 payload_drops={payloads} microsteps={microsteps}");
}

/// A source failure wakes its destination without a route value or a completed source frontier.
pub fn dependency_failure() {
    let _scenario = SCENARIOS.lock().unwrap();
    let (entered, blocked) = mpsc::channel();
    let (release, held) = mpsc::channel();
    let seen = Arc::new(AtomicUsize::new(0));
    let observations = seen.clone();
    let (builder, _, _) = application::assemble(
        move || producer::SourceState {
            state: SourceState {
                on_start: Box::new(move || {
                    entered.send(()).unwrap();
                    held.recv_timeout(TIMEOUT).unwrap();
                    panic!("controlled source failure before route publication");
                }),
            },
        },
        move || consumer::SinkState {
            state: SinkState {
                on_receive: Box::new(move |_, _| {
                    observations.fetch_add(1, Ordering::SeqCst);
                }),
            },
        },
    )
    .unwrap();
    let observer = builder.observer();
    let execution = std::thread::spawn(move || builder.run());
    blocked.recv_timeout(TIMEOUT).unwrap();
    assert_eq!(seen.load(Ordering::SeqCst), 0);
    release.send(()).unwrap();
    assert!(matches!(observer.wait(), TerminalStatus::Failed(_)));
    assert_joined(&execution.join().unwrap(), true);
    assert_eq!(seen.load(Ordering::SeqCst), 0);
    println!("MULTI_OK dependency_failure received=0 joined=2");
}

/// Rejected deployment profiles and lease capacity execute no authored factory.
pub fn rejected_setup() {
    let _scenario = SCENARIOS.lock().unwrap();
    let before = crate::FACTORIES.load(Ordering::SeqCst);
    let result = generated::DeploymentParts::<Leases>::prepare(ExecutionProfile {
        allow_execute_late: true,
        ..application::profile()
    });
    assert!(result.is_err());
    assert!(
        generated::DeploymentParts::<boomerang_hosted::NativeLeaseStorage<1>>::prepare(
            application::profile()
        )
        .is_err()
    );
    assert_eq!(crate::FACTORIES.load(Ordering::SeqCst), before);
    println!("MULTI_OK rejected_setup factories=0");
}

/// Actual generated bindings retain a staged route when worker payload storage has no free slot.
/// Shared peer failure then wakes cleanup without requiring that slot to become available.
pub fn capacity_failure() {
    let _scenario = SCENARIOS.lock().unwrap();
    let initial_drops = DROPS.load(Ordering::SeqCst);
    use boomerang_hosted::{HostedSignal, OwnedLeasePool, SharedGate};
    use boomerang_runtime::{
        error::ExecutionError,
        execution::{driver::DriverStep, failure::FailureSignal, ingress::IngressBinding},
        sched::{admission::AdmissionExt, routes},
        time::ExecutionEpoch,
    };
    use boomerang_runtime_types::image::RouteIndex;
    let profile = application::profile();
    let parts = generated::DeploymentParts::<Leases>::prepare(profile).unwrap();
    let signals = HostedSignal::group(2);
    let mut resources = parts
        .sink
        .execution_resources
        .map_gate(|gate| Ok(SharedGate::new(gate)))
        .unwrap();
    let mut gate = resources.gate_mut().clone();
    let leases = OwnedLeasePool::<crate::Token, 32>::new(ExecutionEpoch(73)).unwrap();
    let value = leases.insert(crate::Token(5)).unwrap();
    let mut rejected = None;
    let mut app = resources
        .initialize(
            NativeClock::new().bind(profile.epoch),
            signals[1].clone(),
            |initialization| {
                let mut bindings = parts
                    .sink
                    .binding_resources
                    .initialize(initialization, Default::default());
                for _ in 0..32 {
                    bindings
                        .insert_route(
                            RouteIndex::new(0),
                            generated::sink::IngressValue::R0(leases.retain(&value).unwrap()),
                        )
                        .map_err(|(error, _)| error)
                        .unwrap();
                }
                let overflow = bindings.insert_route(
                    RouteIndex::new(0),
                    generated::sink::IngressValue::R0(leases.retain(&value).unwrap()),
                );
                rejected = Some(match overflow {
                    Err((ExecutionError::Capacity { .. }, value)) => value,
                    _ => {
                        panic!("the 33rd delivery must preserve its value after capacity rejection")
                    }
                });
                Ok(bindings)
            },
        )
        .unwrap();
    let delivery = rejected.unwrap();
    let elapsed = Duration::from_secs(3600);
    let submitted = if cfg!(feature = "physical-route") {
        routes::submit_physical(
            &mut gate,
            &signals[1],
            RouteIndex::new(0),
            1,
            &mut FutureCapture(ClockSample {
                epoch: profile.epoch,
                elapsed,
            }),
            delivery,
        )
    } else {
        routes::submit_logical(
            &mut gate,
            &signals[1],
            RouteIndex::new(0),
            1,
            Tag::new(elapsed, 0),
            delivery,
        )
    };
    submitted.map_err(|rejected| rejected.cause).unwrap();
    for _ in 0..8 {
        app.step_with_ingress().unwrap();
    }
    assert_eq!(
        gate.outstanding(),
        1,
        "full worker storage must retain the staged route"
    );
    signals[0].latch(ExecutionError::Platform);
    let terminal = (0..1000).find_map(|_| match app.step_with_ingress() {
        Ok(DriverStep::Terminal(terminal)) => Some(terminal),
        Ok(_) | Err(_) => None,
    });
    assert_eq!(terminal, Some(Terminal::Failed(ExecutionError::Platform)));
    assert_eq!(gate.outstanding(), 0);
    drop(app);
    drop(value);
    drop(leases);
    assert_eq!(DROPS.load(Ordering::SeqCst) - initial_drops, 1);
    println!("MULTI_OK capacity_failure staged=1 retired=1");
}

/// A selected future physical release cannot postpone shared peer failure.
pub fn physical_failure() {
    let _scenario = SCENARIOS.lock().unwrap();
    use boomerang_hosted::{HostedSignal, NativeClock, OwnedLeasePool, SharedGate};
    use boomerang_runtime::{
        error::ExecutionError,
        execution::{
            driver::DriverStep,
            failure::{FailureSignal, WaitRegistration},
            ingress,
            setup::Pacing,
        },
    };
    let profile = ExecutionProfile {
        pacing: Pacing::Native,
        ..application::profile()
    };
    let parts = generated::DeploymentParts::<Leases>::prepare(profile).unwrap();
    let signals = HostedSignal::group(2);
    let mut sink = parts
        .sink
        .execution_resources
        .map_gate(|gate| Ok(SharedGate::new(gate)))
        .unwrap();
    let destination = sink.gate_mut().clone();
    let mut resources = parts
        .source
        .execution_resources
        .map_gate(|gate| Ok(SharedGate::new(gate)))
        .unwrap();
    let mut gate = resources.gate_mut().clone();
    let leases = OwnedLeasePool::new(profile.epoch).unwrap();
    let mut app = resources
        .initialize_with_bindings(
            NativeClock::new().bind(profile.epoch),
            signals[0].clone(),
            |initialization| {
                Ok(parts
                    .source
                    .binding_resources
                    .initialize(
                        initialization,
                        Default::default(),
                        generated::source::LeasePools {
                            source__Source_2foutput: leases,
                        },
                    )
                    .with_routes(generated::source::Routes {
                        r0: (destination, signals[1].clone()),
                    }))
            },
        )
        .unwrap();
    let mut sink = sink
        .initialize(
            NativeClock::new().bind(profile.epoch),
            signals[1].clone(),
            |initialization| {
                Ok(parts
                    .sink
                    .binding_resources
                    .initialize(initialization, Default::default()))
            },
        )
        .unwrap();
    // Startup publication settles before the future native capture enters canonical admission.
    for _ in 0..100 {
        app.step_with_ingress().unwrap();
        sink.step_with_ingress().unwrap();
    }
    generated::source::Inputs::<Leases, _>::new(|action, value| {
        ingress::submit(
            &mut gate,
            &signals[0],
            action,
            &mut FutureCapture(ClockSample {
                epoch: profile.epoch,
                elapsed: Duration::from_secs(3600),
            }),
            value,
        )
    })
    .submit_source_action_Source_2fnative(91)
    .unwrap();
    let pending = (0..1000).find_map(|_| match app.step_with_ingress().unwrap() {
        DriverStep::Pending { wait, registration } if wait.physical_release.is_some() => {
            Some(registration)
        }
        _ => None,
    });
    assert!(
        pending.is_some(),
        "generated native input must wait for its physical release"
    );
    let token = signals[0].token();
    signals[1].latch(ExecutionError::Platform);
    assert_eq!(signals[0].register(token), WaitRegistration::Ready);
    let terminal = (0..1000).find_map(|_| match app.step_with_ingress() {
        Ok(DriverStep::Terminal(terminal)) => Some(terminal),
        Ok(_) | Err(_) => None,
    });
    assert_eq!(terminal, Some(Terminal::Failed(ExecutionError::Platform)));
    println!("MULTI_OK physical_failure pending=true interrupted=true");
}

#[cfg(test)]
mod tests {
    #[test]
    fn generated_startup_routes_and_native_input() {
        super::trace();
    }
    #[test]
    fn generated_peer_failure_interrupts_dependencies() {
        super::dependency_failure();
    }
    #[test]
    fn generated_peer_failure_interrupts_full_payload_storage() {
        super::capacity_failure();
    }
    #[test]
    fn generated_peer_failure_interrupts_physical_release() {
        super::physical_failure();
    }
    #[test]
    fn generated_setup_rejects_before_authored_state() {
        super::rejected_setup();
    }
}
