//! Private coordinator interleavings, lock exclusion, and native wait boundaries.
//!
//! These scenarios require canonical phase inspection or private transport access.
//! The crate-level deployment suites cover public execution contracts.

use crate::test_support::images;
use crate::{
    DeploymentRunner, ExecutionObserver, ExecutionOptions, NativeClock, SupervisorClock,
    TerminalStatus, WorkerPhase,
};
use boomerang_runtime::{
    execution::{
        failure::FailureSignal,
        invocation::{CallbackOutcome, Command},
    },
    sched::{
        effects::{DirectOutcome, OutputOutcome},
        lifecycle::StopRequest,
        machine::Terminal,
    },
    time::Tag,
};
use boomerang_runtime_types::image::*;
use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc, Arc, Barrier,
    },
    time::{Duration, Instant},
};

use crate::test_support::{
    self as fixtures, clock, options, Body, Definition, InputBody, InputDefinition, Running,
};
use boomerang_runtime::storage::{inline_table, PayloadPool, Slot};
use std::sync::Mutex;

pub(super) type Inspection = Box<dyn FnOnce(&super::CoordinatorLoop) + Send>;
fn inspect<R: Send + 'static>(
    control: &super::Control,
    read: impl FnOnce(&super::CoordinatorLoop) -> R + Send + 'static,
) -> R {
    let (send, receive) = crossbeam_channel::bounded(1);
    assert!(
        control.send(super::Message::Inspect(Box::new(move |coordinator| {
            send.send(read(coordinator)).unwrap();
        })))
    );
    receive
        .recv_timeout(Duration::from_secs(5))
        .expect("coordinator inspection")
}
fn launch(runner: DeploymentRunner) -> (Arc<super::Control>, Running) {
    let control = runner.observer().0;
    let execution = fixtures::launch(runner);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !control.start_allowed() && control.failure().is_none() {
        assert!(Instant::now() < deadline, "startup did not complete");
        std::thread::yield_now();
    }
    (control, execution)
}

pub(super) fn wait_phase(
    observer: &ExecutionObserver,
    enclave: EnclaveId<'static>,
    expected: WorkerPhase,
) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let phase = inspect(&observer.0, move |service| service.workers[&enclave].phase);
        if phase == expected {
            return;
        }
        assert_eq!(observer.status(), TerminalStatus::Pending);
        assert!(Instant::now() < deadline, "worker phase did not arrive");
        std::thread::yield_now();
    }
}

#[test]
fn callback_returns_to_its_journal_without_lifecycle_access() {
    for monitored in [false, true] {
        let mut opts = options();
        if monitored {
            opts.deadlines.callback = Some(Duration::from_secs(3600));
        }
        let release_callback = Arc::new(Barrier::new(2));
        let held_callback = release_callback.clone();
        let release_journal = Arc::new(Barrier::new(2));
        let held_journal = release_journal.clone();
        let (entered, ready) = mpsc::channel();
        let (journal, imported) = mpsc::channel();
        let mut runner = DeploymentRunner::new(opts);
        runner
            .add::<crate::test_support::DriverDefinition>(
                crate::test_support::driver_profile(),
                clock(),
                move |_| {
                    let mut body = Body::new(move || {
                        entered.send(()).unwrap();
                        held_callback.wait();
                        CallbackOutcome {
                            effect: OutputOutcome::Direct(DirectOutcome::Committed),
                            failed: false,
                        }
                    });
                    body.report_hold = Some((journal, held_journal));
                    Ok(body)
                },
            )
            .unwrap();
        let (control, mut execution) = launch(runner);
        ready.recv_timeout(Duration::from_secs(5)).unwrap();
        let lifecycle = control.admission.lock().unwrap();
        release_callback.wait();
        let result = imported.recv_timeout(Duration::from_secs(2));
        drop(lifecycle);
        release_journal.wait();
        let report = execution.join();
        assert!(
            result.is_ok(),
            "callback completion acquired lifecycle control"
        );
        assert!(report.failure.is_none());
        assert_eq!(
            report.workers[&EnclaveId::new("first")].execution.effects[&ReactorIndex::new(0)]
                .commitments,
            1
        );
    }
}

#[test]
fn external_abort_interrupts_native_physical_waits() {
    {
        let called = Arc::new(AtomicUsize::new(0));
        let mut opts = images::profile();
        opts.pacing = boomerang_runtime::execution::setup::Pacing::Native;
        opts.physical_mapping = true;
        let mut runner = DeploymentRunner::new(ExecutionOptions::default());
        let count = called.clone();
        runner
            .add::<Definition<0>>(
                opts,
                NativeClock::new()
                    .bind(opts.epoch)
                    .with_origin_for_test(Instant::now() + Duration::from_secs(3600)),
                move |_| {
                    Ok(Body::new(move || {
                        count.fetch_add(1, Ordering::SeqCst);
                        CallbackOutcome::unit()
                    }))
                },
            )
            .unwrap();
        let (_control, mut execution) = launch(runner);
        let observer = execution.observer();
        wait_phase(&observer, EnclaveId::new("first"), WorkerPhase::Waiting);
        execution.stop(StopRequest::Abort).unwrap();
        assert_eq!(
            execution.join().workers[&EnclaveId::new("first")]
                .execution
                .terminal,
            Some(Terminal::Aborted)
        );
        assert_eq!(called.load(Ordering::SeqCst), 0);
        assert_eq!(observer.status(), TerminalStatus::Succeeded);
    }
}

#[test]
fn authored_stop_uses_one_common_boundary_after_the_active_peer_report() {
    let release = Arc::new(Barrier::new(2));
    let held = release.clone();
    // Retain a live worker until the selected boundary has been inspected.
    let (retirement, cleanup_hold) = mpsc::channel();
    let callbacks = Arc::new(Barrier::new(2));
    let first_callback = callbacks.clone();
    let (entered, ready) = mpsc::channel();
    let mut runner = DeploymentRunner::new(ExecutionOptions::default());
    runner
        .add::<Definition<0>>(images::profile(), clock(), move |_| {
            let mut body = Body::new(move || {
                first_callback.wait();
                CallbackOutcome::unit()
            });
            body.cleanup = Some(Box::new(move || {
                cleanup_hold
                    .recv_timeout(Duration::from_secs(5))
                    .expect("test did not release cleanup");
            }));
            body.commands[0] = Some(Command::Stop(StopRequest::Graceful {
                delay: Duration::from_nanos(7),
            }));
            Ok(body)
        })
        .unwrap();
    runner
        .add::<Definition<1>>(images::profile(), clock(), move |_| {
            let mut body = Body::new(move || {
                callbacks.wait();
                CallbackOutcome::unit()
            });
            body.report_hold = Some((entered, held));
            Ok(body)
        })
        .unwrap();
    let (control, mut execution) = launch(runner);
    ready.recv().unwrap();
    use boomerang_runtime::execution::deployment::{MemberIndex, StopControl};
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let (first, second) = inspect(&control, |service| {
            (
                service.coordinator.instruction(MemberIndex::new(0)),
                service.coordinator.instruction(MemberIndex::new(1)),
            )
        });
        if matches!(first, StopControl::Gather { .. }) {
            assert!(matches!(second, StopControl::Gather { .. }));
            break;
        }
        assert!(
            Instant::now() < deadline,
            "authored stop did not reach coordinator"
        );
        std::thread::yield_now();
    }
    release.wait();
    loop {
        let instruction = inspect(&control, |service| {
            service.coordinator.instruction(MemberIndex::new(0))
        });
        if let StopControl::Selected { tag, idle: false } = instruction {
            assert_eq!(tag, Tag::new(Duration::from_nanos(50_000_007), 0));
            break;
        }
        assert!(Instant::now() < deadline, "common stop was not selected");
        std::thread::yield_now();
    }
    retirement.send(()).unwrap();
    let report = execution.join();
    assert!(report.failure.is_none());
    assert!(report
        .workers
        .values()
        .all(|row| row.execution.terminal == Some(Terminal::Graceful)));
}

#[test]
fn queued_stop_survives_deadline_inspection_before_the_coordinator_wait() {
    struct PausedInspection {
        entered: mpsc::Sender<()>,
        release: Barrier,
        inspected: std::sync::atomic::AtomicBool,
    }
    impl SupervisorClock for PausedInspection {
        fn now(&self) -> Duration {
            Duration::ZERO
        }
        fn wait_for(&self, _: Duration) -> Option<Duration> {
            if !self.inspected.swap(true, Ordering::SeqCst) {
                self.entered.send(()).unwrap();
                self.release.wait();
            }
            None
        }
    }
    let (entered, inspecting) = mpsc::channel();
    let clock_owner = Arc::new(PausedInspection {
        entered,
        release: Barrier::new(2),
        inspected: std::sync::atomic::AtomicBool::new(false),
    });
    let mut opts = options();
    opts.deadlines.callback = Some(Duration::from_secs(3600));
    opts.supervisor_clock = clock_owner.clone();
    let (callback_entered, callback_ready) = mpsc::channel();
    let callback = Arc::new(Barrier::new(2));
    let held = callback.clone();
    let mut runner = DeploymentRunner::new(opts);
    runner
        .add::<Definition<0>>(images::profile(), clock(), move |_| {
            Ok(Body::new(move || {
                callback_entered.send(()).unwrap();
                held.wait();
                CallbackOutcome::unit()
            }))
        })
        .unwrap();
    let (control, mut execution) = launch(runner);
    inspecting.recv_timeout(Duration::from_secs(5)).unwrap();
    callback_ready.recv_timeout(Duration::from_secs(5)).unwrap();
    let control = control.clone();
    let observer = execution.observer();
    // Only the new stop request supplies the wake across this inspection-to-wait boundary.
    control.wake.take();
    let revision = control.revision.load(Ordering::Acquire);
    execution.stop(StopRequest::Abort).unwrap();
    clock_owner.release.wait();
    let deadline = Instant::now() + Duration::from_secs(2);
    while control.revision.load(Ordering::Acquire) == revision && Instant::now() < deadline {
        std::thread::yield_now();
    }
    let applied = control.revision.load(Ordering::Acquire) != revision;
    // Rescue after recording failure, so a regression cannot leave the test's callback blocked forever.
    observer.notify_supervisor();
    callback.wait();
    let report = execution.join();
    assert!(applied, "coordinator lost the accepted stop request's wake");
    assert!(report.failure.is_none());
    assert_eq!(
        report.workers[&EnclaveId::new("first")].execution.terminal,
        Some(Terminal::Aborted)
    );
}

#[test]
fn inbox_publication_finishes_while_destination_admission_is_held() {
    use boomerang_runtime::sched::admission::AdmissionGate;
    let mut runner = DeploymentRunner::new(ExecutionOptions::default());
    let inputs = runner
        .add_with_resources::<InputDefinition, _>(
            images::profile(),
            clock(),
            |epoch| PayloadPool::new(epoch, inline_table(2, |_| Slot::default())?),
            |_, pool| {
                Ok(InputBody {
                    pool,
                    seen: Arc::new(Mutex::new(Vec::new())),
                })
            },
        )
        .unwrap();
    let (_control, mut execution) = launch(runner);
    let mut sender = inputs.get().unwrap();
    let captured = sender.reserve(ActionIndex::new(0)).unwrap();
    let mut gate = inputs.prepared.get().unwrap().destination().0.clone();
    let (entered, held) = mpsc::channel();
    let release = Barrier::new(2);
    let (published, complete) = mpsc::channel();
    let outcome = std::thread::scope(|scope| {
        scope.spawn(|| {
            gate.with(|_| {
                entered.send(()).unwrap();
                release.wait();
            })
        });
        held.recv_timeout(Duration::from_secs(5)).unwrap();
        scope.spawn(move || {
            let result = captured.publish(
                boomerang_runtime::time::ClockSample {
                    epoch: images::profile().epoch,
                    elapsed: Duration::ZERO,
                },
                63,
            );
            published.send(result).unwrap();
        });
        let outcome = complete.recv_timeout(Duration::from_secs(2));
        release.wait();
        outcome
    });
    execution.stop(StopRequest::Abort).unwrap();
    assert!(execution.join().failure.is_none());
    assert!(
        outcome.is_ok(),
        "publication acquired the destination admission gate"
    );
    assert!(outcome.unwrap().is_ok());
}

#[test]
fn reservation_wins_idle_retirement_and_accepted_input_executes_once() {
    let release = Arc::new(Barrier::new(2));
    let held = release.clone();
    let (entered, ready) = mpsc::channel();
    let mut runner = DeploymentRunner::new(options());
    runner
        .add::<Definition<0>>(images::profile(), clock(), move |_| {
            Ok(Body::new(move || {
                entered.send(()).unwrap();
                held.wait();
                CallbackOutcome::unit()
            }))
        })
        .unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let observations = seen.clone();
    let inputs = runner
        .add_with_resources::<InputDefinition, _>(
            images::profile(),
            clock(),
            |epoch| PayloadPool::new(epoch, inline_table(2, |_| Slot::default())?),
            move |_, pool| {
                Ok(InputBody {
                    pool,
                    seen: observations,
                })
            },
        )
        .unwrap();
    let (_control, mut execution) = launch(runner);
    ready.recv().unwrap();
    let mut gate = inputs.get().unwrap();
    let signal = inputs.signal().unwrap();
    let reserved = gate.reserve(ActionIndex::new(0)).unwrap();
    release.wait();
    wait_phase(
        &execution.observer(),
        EnclaveId::new("first"),
        WorkerPhase::Waiting,
    );
    assert_eq!(execution.observer().status(), TerminalStatus::Pending);
    reserved
        .publish(
            boomerang_runtime::time::ClockSample {
                epoch: images::profile().epoch,
                elapsed: Duration::ZERO,
            },
            37,
        )
        .unwrap();
    assert!(execution.join().failure.is_none());
    assert_eq!(*seen.lock().unwrap(), [37]);
    assert!(matches!(
        gate.reserve(ActionIndex::new(0)),
        Err(boomerang_runtime::execution::input::InputError::Admission(
            boomerang_runtime::error::AdmissionError::Closed
        ))
    ));
    assert!(signal.failure().is_none());
}

#[test]
fn graceful_stop_retains_a_preexisting_producer_reservation() {
    let mut runner = DeploymentRunner::new(ExecutionOptions::default());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let observations = seen.clone();
    let inputs = runner
        .add_with_resources::<InputDefinition, _>(
            images::profile(),
            clock(),
            |epoch| PayloadPool::new(epoch, inline_table(2, |_| Slot::default())?),
            move |_, pool| {
                Ok(InputBody {
                    pool,
                    seen: observations,
                })
            },
        )
        .unwrap();
    let (_control, mut execution) = launch(runner);
    let mut gate = inputs.get().unwrap();
    let reservation = gate.reserve(ActionIndex::new(0)).unwrap();
    execution
        .stop(StopRequest::Graceful {
            delay: Duration::from_nanos(10),
        })
        .unwrap();
    wait_phase(
        &execution.observer(),
        EnclaveId::new("enclave"),
        WorkerPhase::Waiting,
    );
    let before = !execution.is_finished();
    reservation
        .publish(
            boomerang_runtime::time::ClockSample {
                epoch: images::profile().epoch,
                elapsed: Duration::ZERO,
            },
            41,
        )
        .unwrap();
    assert!(before);
    assert!(execution.join().failure.is_none());
    assert_eq!(*seen.lock().unwrap(), [41]);
}

#[test]
fn ordinary_gate_work_completes_while_lifecycle_control_is_held() {
    use boomerang_runtime::sched::admission::AdmissionGate;
    let mut runner = DeploymentRunner::new(ExecutionOptions::default());
    let inputs = runner
        .add_with_resources::<InputDefinition, _>(
            images::profile(),
            clock(),
            |epoch| PayloadPool::new(epoch, inline_table(2, |_| Slot::default())?),
            |_, pool| {
                Ok(InputBody {
                    pool,
                    seen: Arc::new(Mutex::new(Vec::new())),
                })
            },
        )
        .unwrap();
    let (control, mut execution) = launch(runner);
    wait_phase(
        &execution.observer(),
        EnclaveId::new("enclave"),
        WorkerPhase::Waiting,
    );
    let lifecycle = control.admission.lock().unwrap();
    let mut gate = inputs.prepared.get().unwrap().destination().0.clone();
    let (done, completed) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        gate.with(|_| ());
        done.send(()).unwrap();
    });
    // This timeout limits a broken-lock deadlock; it does not establish scheduler timing.
    let result = completed.recv_timeout(Duration::from_secs(2));
    drop(lifecycle);
    worker.join().unwrap();
    execution.stop(StopRequest::Abort).unwrap();
    execution.join();
    assert!(
        result.is_ok(),
        "ordinary machine gate access acquired lifecycle control"
    );
}

#[test]
fn completed_commitment_survives_a_later_peer_failure() {
    let fail = Arc::new(Barrier::new(2));
    let held = fail.clone();
    let (sent, committed) = mpsc::channel();
    let mut runner = DeploymentRunner::new(ExecutionOptions::default());
    runner
        .add::<crate::test_support::DriverDefinition>(
            crate::test_support::driver_profile(),
            clock(),
            move |_| {
                Ok(Body::new(move || {
                    sent.send(()).unwrap();
                    CallbackOutcome {
                        effect: OutputOutcome::Direct(DirectOutcome::Committed),
                        failed: false,
                    }
                }))
            },
        )
        .unwrap();
    runner
        .add::<Definition<1>>(images::profile(), clock(), move |_| {
            Ok(Body::new(move || {
                held.wait();
                panic!("peer fails after retained commitment")
            }))
        })
        .unwrap();
    let (_control, mut execution) = launch(runner);
    // A physical release wait can also precede the callback.
    committed.recv_timeout(Duration::from_secs(5)).unwrap();
    wait_phase(
        &execution.observer(),
        EnclaveId::new("first"),
        WorkerPhase::Waiting,
    );
    fail.wait();
    assert!(matches!(
        execution.observer().wait(),
        TerminalStatus::Failed(_)
    ));
    let report = execution.join();
    assert_eq!(
        report.workers[&EnclaveId::new("first")].execution.effects[&ReactorIndex::new(0)]
            .commitments,
        1
    );
}

#[cfg(feature = "output-observation")]
#[test]
fn output_waits_are_local_to_the_selected_enclave_and_epoch() {
    use crate::ObserveError;
    use boomerang_runtime::time::ProgressBound;
    let mut runner = DeploymentRunner::new(ExecutionOptions::default());
    let (release, held) = mpsc::channel();
    let (entered, started) = mpsc::channel();
    runner
        .add::<fixtures::DriverDefinition>(fixtures::driver_profile(), clock(), |_| {
            Ok(Body::new(|| CallbackOutcome {
                effect: OutputOutcome::Direct(DirectOutcome::Committed),
                failed: false,
            }))
        })
        .unwrap();
    runner
        .add::<Definition<1>>(fixtures::driver_profile(), clock(), move |_| {
            Ok(Body::new(move || {
                entered.send(()).unwrap();
                held.recv_timeout(Duration::from_secs(10)).unwrap();
                CallbackOutcome::unit()
            }))
        })
        .unwrap();
    let owner = ReactorIndex::new(0);
    let first = runner
        .output_observer(EnclaveId::new("first"), owner)
        .unwrap();
    let second = runner
        .output_observer(EnclaveId::new("second"), owner)
        .unwrap();
    let bound = ProgressBound::ThroughTime(Duration::from_millis(55));
    let pending = second.request(bound).unwrap();
    let request = first.request(bound).unwrap();
    assert!(matches!(first.request(bound), Err(ObserveError::Busy)));
    let (_, mut execution) = launch(runner);
    started.recv_timeout(Duration::from_secs(5)).unwrap();
    let proof = request.wait_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(proof.bound, bound);
    assert_eq!(proof.enclave, EnclaveId::new("first"));
    assert_eq!(proof.epoch, images::profile().epoch);
    assert_eq!(proof.reactor, owner);
    assert_eq!(proof.effects.commitments, 1);
    assert_eq!(
        pending.wait_timeout(Duration::ZERO),
        Err(ObserveError::Timeout)
    );
    let next = second
        .request(ProgressBound::ThroughTag(Tag::ZERO))
        .unwrap();
    release.send(()).unwrap();
    assert_eq!(
        next.wait_timeout(Duration::from_secs(5)).unwrap().bound,
        ProgressBound::ThroughTag(Tag::ZERO)
    );
    let unfinished = first
        .request(ProgressBound::ThroughTime(Duration::from_secs(3600)))
        .unwrap();
    execution.stop(StopRequest::Abort).unwrap();
    execution.join();
    assert!(unfinished.wait().is_err());
    assert!(first.request(bound).is_err());
}

#[cfg(feature = "output-observation")]
#[test]
fn deployment_failure_during_proof_precedes_reply() {
    use boomerang_runtime::{
        error::ExecutionError,
        sched::{effects::EffectSummary, progress::Completion},
        time::{ExecutionEpoch, ProgressBound},
    };
    let (control, _coordinator) = super::Control::new(ExecutionOptions::default());
    let service = crate::deployment::output::Service::new(
        ExecutionEpoch(1),
        EnclaveId::new("first"),
        Some(std::time::Instant::now()),
        control.clone(),
    );
    let observer = service.observer(ReactorIndex::new(0));
    let request = observer
        .request(ProgressBound::ThroughTime(Duration::ZERO))
        .unwrap();
    service.poll(false, |_, _| {
        control.failure.set(ExecutionError::Invocation).unwrap();
        (
            Completion::Complete,
            Ok(EffectSummary {
                commitments: 1,
                failed: false,
                unknown: false,
            }),
        )
    });
    drop(_coordinator);
    assert_eq!(
        request.wait(),
        Err(crate::ObserveError::Failed(ExecutionError::Invocation))
    );
}
