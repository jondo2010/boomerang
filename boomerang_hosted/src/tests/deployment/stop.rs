//! Public stop behavior through native deployment execution.

use super::*;

#[test]
fn run_joins_workers_with_coordination_on_the_calling_thread() {
    struct CallerClock {
        caller: std::thread::ThreadId,
        inspected: mpsc::Sender<()>,
    }
    impl SupervisorClock for CallerClock {
        fn now(&self) -> Duration {
            Duration::ZERO
        }
        fn wait_for(&self, _: Duration) -> Option<Duration> {
            assert_eq!(std::thread::current().id(), self.caller);
            let _ = self.inspected.send(());
            None
        }
    }
    let mut opts = options();
    opts.deadlines.cleanup = Some(Duration::from_secs(3600));
    let (inspected, inspection) = mpsc::channel();
    opts.supervisor_clock = Arc::new(CallerClock {
        caller: std::thread::current().id(),
        inspected,
    });
    let release = Arc::new(Barrier::new(2));
    let held = release.clone();
    let (entered, ready) = mpsc::channel();
    let mut runner = DeploymentRunner::new(opts);
    runner
        .add::<Definition<0>>(images::profile(), clock(), move |_| {
            let mut body = Body::new(CallbackOutcome::unit);
            body.cleanup = Some(Box::new(move || {
                entered.send(()).unwrap();
                held.wait();
            }));
            Ok(body)
        })
        .unwrap();
    let releaser = std::thread::spawn(move || {
        ready.recv_timeout(Duration::from_secs(5)).unwrap();
        let result = inspection.recv_timeout(Duration::from_secs(5));
        // Release cleanup even if the coordinator fails to inspect its retained deadline.
        if result.is_err() {
            release.wait();
            panic!("coordinator did not inspect cleanup deadline");
        }
        release.wait();
    });
    let report = runner.run();
    releaser.join().unwrap();
    assert!(report.failure.is_none());
    assert!(report
        .workers
        .values()
        .all(|worker| worker.joined && worker.execution.cleanup_complete));
}

#[test]
fn control_handle_stops_before_run_and_observes_verified_completion() {
    let constructed = Arc::new(AtomicUsize::new(0));
    let factory = constructed.clone();
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let mut runner = DeploymentRunner::new(options());
    runner
        .add::<Definition<0>>(images::profile(), clock(), move |_| {
            factory.fetch_add(1, Ordering::SeqCst);
            Ok(Body::new(move || {
                count.fetch_add(1, Ordering::SeqCst);
                CallbackOutcome::unit()
            }))
        })
        .unwrap();
    let handle = runner.handle();
    handle.stop(StopRequest::Abort).unwrap();
    assert_eq!(handle.status(), TerminalStatus::Pending);
    let report = runner.run();
    assert!(report.failure.is_none());
    assert_eq!(constructed.load(Ordering::SeqCst), 1);
    assert_eq!(
        report.workers[&EnclaveId::new("first")].execution.terminal,
        Some(Terminal::Aborted)
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(report
        .workers
        .values()
        .all(|worker| worker.joined && worker.execution.cleanup_complete));
    assert_eq!(handle.wait(), TerminalStatus::Succeeded);
}
