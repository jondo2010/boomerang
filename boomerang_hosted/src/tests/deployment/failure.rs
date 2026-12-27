//! Public failure behavior through native deployment execution.

use super::*;

struct ManualSupervisor(AtomicUsize);
impl SupervisorClock for ManualSupervisor {
    fn now(&self) -> Duration {
        Duration::from_nanos(self.0.load(Ordering::SeqCst) as u64)
    }
    fn wait_for(&self, _: Duration) -> Option<Duration> {
        None
    }
}

#[test]
fn callback_panic_reports_failure_before_blocked_peer_returns() {
    let in_callback = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));
    let mut runner = DeploymentRunner::new(options());
    let enter = in_callback.clone();
    let leave = release.clone();
    runner
        .add::<Definition<0>>(images::profile(), clock(), move |_| {
            Ok(Body::new(move || {
                enter.wait();
                leave.wait();
                CallbackOutcome {
                    effect: OutputOutcome::Direct(DirectOutcome::Committed),
                    failed: false,
                }
            }))
        })
        .unwrap();
    let enter = in_callback;
    runner
        .add::<Definition<1>>(images::profile(), clock(), move |_| {
            Ok(Body::new(move || {
                enter.wait();
                panic!("authored callback diagnostic")
            }))
        })
        .unwrap();
    let mut execution = super::launch(runner);
    let observer = execution.observer();
    assert!(matches!(observer.wait(), TerminalStatus::Failed(_)));
    assert!(!execution.is_finished());
    release.wait();
    let report = execution.join().clone();
    assert!(report
        .failure
        .as_ref()
        .unwrap()
        .to_string()
        .contains("authored callback diagnostic"));
    assert_eq!(
        report.workers[&EnclaveId::new("first")].execution.effects[&ReactorIndex::new(0)]
            .commitments,
        1
    );
    assert!(
        report.workers[&EnclaveId::new("second")].execution.effects[&ReactorIndex::new(0)].unknown
    );
}

#[test]
fn factory_panic_wakes_peer_cleanup_waiter_before_join() {
    let initialized = Arc::new(Barrier::new(2));
    let mut runner = DeploymentRunner::new(options());
    let observer = runner.observer();
    let entered = initialized.clone();
    runner
        .add::<Definition<0>>(images::profile(), clock(), move |_| {
            let waiter = std::thread::spawn(move || {
                assert!(matches!(observer.wait(), TerminalStatus::Failed(_)))
            });
            let mut body = Body::new(|| panic!("startup must not dispatch"));
            body.cleanup = Some(Box::new(move || waiter.join().unwrap()));
            entered.wait();
            Ok(body)
        })
        .unwrap();
    runner
        .add::<Definition<1>>(images::profile(), clock(), move |_| {
            initialized.wait();
            panic!("factory failed")
        })
        .unwrap();
    let mut failure = super::launch(runner);
    assert!(failure.join().failure.is_some());
}

#[test]
fn native_deadline_fails_a_live_factory_without_publishing_exports() {
    let native = Arc::new(ManualSupervisor(AtomicUsize::new(0)));
    let mut opts = options();
    opts.deadlines.factory = Some(Duration::from_nanos(10));
    opts.supervisor_clock = native.clone();
    let mut runner = DeploymentRunner::new(opts);
    let observer = runner.observer();
    let release = Arc::new(Barrier::new(2));
    let held = release.clone();
    let (entered, ready) = mpsc::channel();
    let inputs = runner
        .add::<Definition<0>>(images::profile(), clock(), move |_| {
            entered.send(()).unwrap();
            held.wait();
            Ok(Body::new(|| panic!("expired startup dispatched")))
        })
        .unwrap();
    let owner = std::thread::spawn(move || super::launch(runner));
    ready.recv().unwrap();
    native.0.store(10, Ordering::SeqCst);
    observer.notify_supervisor();
    assert!(matches!(observer.wait(), TerminalStatus::Failed(_)));
    let mut failure = owner.join().unwrap();
    assert!(inputs.get().is_none());
    assert!(!failure.is_finished());
    release.wait();
    let report = failure.join();
    assert_eq!(
        report.failure.as_ref().unwrap().cause,
        FailureCause::Deadline
    );
    assert!(report.workers[&EnclaveId::new("first")].joined);
}

#[test]
fn callback_and_cleanup_deadlines_use_supervisor_time_and_retain_live_handles() {
    for phase in [WorkerPhase::Callback, WorkerPhase::Cleanup] {
        let native = Arc::new(ManualSupervisor(AtomicUsize::new(0)));
        let mut opts = options();
        opts.supervisor_clock = native.clone();
        if phase == WorkerPhase::Callback {
            opts.deadlines.callback = Some(Duration::from_nanos(10));
        } else {
            opts.deadlines.cleanup = Some(Duration::from_nanos(10));
        }
        let release = Arc::new(Barrier::new(2));
        let held = release.clone();
        let (entered, ready) = mpsc::channel();
        let mut runner = DeploymentRunner::new(opts);
        runner
            .add::<Definition<0>>(images::profile(), clock(), move |_| {
                let body = if phase == WorkerPhase::Callback {
                    Body::new(move || {
                        entered.send(()).unwrap();
                        held.wait();
                        CallbackOutcome::unit()
                    })
                } else {
                    let mut body = Body::new(CallbackOutcome::unit);
                    body.cleanup = Some(Box::new(move || {
                        entered.send(()).unwrap();
                        held.wait();
                    }));
                    body
                };
                body.local.set(0);
                Ok(body)
            })
            .unwrap();
        let mut execution = super::launch(runner);
        ready.recv().unwrap();
        native.0.store(10, Ordering::SeqCst);
        execution.observer().notify_supervisor();
        let status = execution.observer().wait();
        assert!(
            matches!(status, TerminalStatus::Failed(ref failure) if failure.cause == FailureCause::Deadline)
        );
        assert!(!execution.is_finished());
        release.wait();
        let report = execution.join();
        assert_eq!(report.failure.as_ref().unwrap().operation, phase);
        assert!(report.workers[&EnclaveId::new("first")].joined);
    }
}

#[test]
fn input_failure_notifies_observer_while_the_worker_cannot_take_another_turn() {
    use boomerang_runtime::execution::failure::FailureSignal;
    let release = Arc::new(Barrier::new(2));
    let held = release.clone();
    let (entered, ready) = mpsc::channel();
    let mut runner = DeploymentRunner::new(options());
    let inputs = runner
        .add::<Definition<0>>(images::profile(), clock(), move |_| {
            Ok(Body::new(move || {
                entered.send(()).unwrap();
                held.wait();
                CallbackOutcome {
                    effect: OutputOutcome::Direct(DirectOutcome::Committed),
                    failed: false,
                }
            }))
        })
        .unwrap();
    let mut execution = super::launch(runner);
    ready.recv().unwrap();
    inputs
        .signal()
        .unwrap()
        .latch(ExecutionError::GenerationExhausted);
    let observed = execution.observer().status();
    assert!(!execution.is_finished());
    release.wait();
    let report = execution.join();
    assert!(matches!(observed, TerminalStatus::Failed(_)));
    assert_eq!(
        report.failure.as_ref().unwrap().cause,
        FailureCause::Runtime(ExecutionError::GenerationExhausted)
    );
    assert_eq!(
        report.workers[&EnclaveId::new("first")].execution.effects[&ReactorIndex::new(0)]
            .commitments,
        1
    );
}

#[test]
fn callback_failure_is_observable_before_report_import_or_another_worker_turn() {
    let release = Arc::new(Barrier::new(2));
    let held = release.clone();
    let (entered, ready) = mpsc::channel();
    let mut runner = DeploymentRunner::new(options());
    runner
        .add::<Definition<0>>(images::profile(), clock(), move |_| {
            let mut body = Body::new(|| panic!("callback before held report"));
            body.report_hold = Some((entered, held));
            Ok(body)
        })
        .unwrap();
    let mut execution = super::launch(runner);
    ready.recv().unwrap();
    let status_before_release = execution.observer().status();
    release.wait();
    let report = execution.join();
    assert!(matches!(status_before_release, TerminalStatus::Failed(_)));
    assert!(
        report.workers[&EnclaveId::new("first")].execution.effects[&ReactorIndex::new(0)].unknown
    );
}

#[test]
fn returned_failure_precedes_report_access_and_later_peer_failure() {
    for (effect, failed, expected) in [
        (
            OutputOutcome::Direct(DirectOutcome::Committed),
            true,
            ExecutionError::Invocation,
        ),
        (
            OutputOutcome::Direct(DirectOutcome::Failed),
            false,
            ExecutionError::Effect,
        ),
        (
            OutputOutcome::Direct(DirectOutcome::Unknown),
            false,
            ExecutionError::Effect,
        ),
    ] {
        let release_report = Arc::new(Barrier::new(2));
        let held_report = release_report.clone();
        let (entered, ready) = mpsc::channel();
        let fail_peer = Arc::new(Barrier::new(2));
        let held_peer = fail_peer.clone();
        let callbacks = Arc::new(Barrier::new(2));
        let first_callback = callbacks.clone();
        let (cleaned, peer_done) = mpsc::channel();
        let mut runner = DeploymentRunner::new(ExecutionOptions::default());
        runner
            .add::<Definition<0>>(images::profile(), clock(), move |_| {
                let mut body = Body::new(move || {
                    first_callback.wait();
                    CallbackOutcome { effect, failed }
                });
                body.report_hold = Some((entered, held_report));
                Ok(body)
            })
            .unwrap();
        runner
            .add::<Definition<1>>(images::profile(), clock(), move |_| {
                let mut body = Body::new(move || {
                    callbacks.wait();
                    held_peer.wait();
                    panic!("later peer callback failure")
                });
                body.cleanup = Some(Box::new(move || cleaned.send(()).unwrap()));
                Ok(body)
            })
            .unwrap();
        let mut execution = super::launch(runner);
        ready.recv().unwrap();
        let before_report = execution.observer().status();
        fail_peer.wait();
        peer_done.recv().unwrap();
        let after_peer = execution.observer().status();
        release_report.wait();
        let report = execution.join();
        let TerminalStatus::Failed(first) = before_report else {
            panic!("returned failure remained pending during report access");
        };
        assert_eq!(first.enclave, Some(EnclaveId::new("first")));
        assert_eq!(first.operation, WorkerPhase::Callback);
        assert_eq!(first.cause, FailureCause::Runtime(expected));
        assert_eq!(after_peer, TerminalStatus::Failed(first.clone()));
        assert_eq!(report.failure.as_ref(), Some(&first));
        let summary =
            report.workers[&EnclaveId::new("first")].execution.effects[&ReactorIndex::new(0)];
        assert_eq!(
            summary.commitments,
            u64::from(effect == OutputOutcome::Direct(DirectOutcome::Committed))
        );
        assert_eq!(
            summary.failed,
            effect == OutputOutcome::Direct(DirectOutcome::Failed)
        );
        assert_eq!(
            summary.unknown,
            effect == OutputOutcome::Direct(DirectOutcome::Unknown)
        );
    }
}

#[test]
fn report_access_panic_preserves_actual_or_unknown_callback_effects() {
    for returned in [true, false] {
        let cleanup = Arc::new(AtomicUsize::new(0));
        let cleaned = cleanup.clone();
        let mut runner = DeploymentRunner::new(options());
        runner
            .add::<crate::test_support::DriverDefinition>(
                crate::test_support::driver_profile(),
                clock(),
                move |_| {
                    let mut body = Body::new(move || {
                        assert!(returned, "callback interrupted before actual outcome");
                        CallbackOutcome {
                            effect: OutputOutcome::Direct(DirectOutcome::Committed),
                            failed: false,
                        }
                    });
                    body.report_panic = true;
                    body.cleanup = Some(Box::new(move || {
                        cleaned.fetch_add(1, Ordering::SeqCst);
                    }));
                    Ok(body)
                },
            )
            .unwrap();
        let mut execution = super::launch(runner);
        let report = execution.join();
        let worker = &report.workers[&EnclaveId::new("first")];
        let summary = worker.execution.effects[&ReactorIndex::new(0)];
        assert_eq!(summary.commitments, u64::from(returned));
        assert_eq!(summary.unknown, !returned);
        assert!(!summary.failed);
        assert!(matches!(
            worker.execution.terminal,
            Some(Terminal::Failed(_))
        ));
        assert!(worker.joined && worker.execution.cleanup_complete);
        assert_eq!(cleanup.load(Ordering::SeqCst), 1);
        let cause = &report.failure.as_ref().unwrap().cause;
        let expected = if returned {
            "report access failed"
        } else {
            "callback interrupted before actual outcome"
        };
        assert_eq!(cause, &FailureCause::Panic(expected.into()));
    }
}

#[test]
fn cleanup_panic_preserves_the_earlier_callback_failure() {
    let mut runner = DeploymentRunner::new(options());
    runner
        .add::<Definition<0>>(images::profile(), clock(), |_| {
            let mut body = Body::new(|| panic!("first callback failure"));
            body.cleanup = Some(Box::new(|| panic!("later cleanup failure")));
            Ok(body)
        })
        .unwrap();
    let mut execution = super::launch(runner);
    let report = execution.join();
    assert!(report
        .failure
        .as_ref()
        .unwrap()
        .to_string()
        .contains("first callback failure"));
    assert!(
        !report.workers[&EnclaveId::new("first")]
            .execution
            .cleanup_complete
    );
}

#[test]
fn clock_failure_does_not_prevent_failed_machine_cleanup() {
    let mut profile = images::profile();
    profile.physical_mapping = true;
    let mut runner = DeploymentRunner::new(options());
    runner
        .add::<Definition<0>>(profile, clock().with_sample_failure(), |_| {
            Ok(Body::new(|| panic!("failed clock dispatched")))
        })
        .unwrap();
    let mut execution = launch(runner);
    assert!(matches!(
        execution.observer().wait(),
        TerminalStatus::Failed(_)
    ));
    assert!(execution.join().workers[&EnclaveId::new("first")]
        .execution
        .terminal
        .is_some());
}
