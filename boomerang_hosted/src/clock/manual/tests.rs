use super::*;

/// Attach a group of real worker signals to a fresh execution.
fn setup(n: usize) -> (ManualClockRegistration, ManualClock, Vec<HostedSignal>) {
    let failure = Arc::new(OnceLock::new());
    let (run, host) = ManualClock::new(ClockDomainId(7));
    run.bind(ExecutionEpoch(1), failure.clone()).unwrap();
    let workers = HostedSignal::group_with_failure(n, failure);
    run.attach(&workers).unwrap();
    (run, host, workers)
}

/// A repeated sample keeps release time stable. A regression prevents all further releases.
#[test]
fn backward_time_permanently_faults_the_shared_clock() {
    let (_run, mut host, workers) = setup(2);
    let mut reader = host.reader();
    assert_eq!(reader.domain(), ClockDomainId(7));
    let first = Duration::from_millis(10);
    host.advance_to(first).unwrap();
    host.advance_to(first).unwrap();
    assert_eq!(
        reader.sample().unwrap(),
        ClockSample {
            epoch: ExecutionEpoch(1),
            elapsed: first
        }
    );
    assert_eq!(host.advance_to(Duration::ZERO), Err(ExecutionError::Timing));
    host.close();
    assert_eq!(host.advance_to(first), Err(ExecutionError::Timing));
    assert_eq!(reader.sample(), Err(ExecutionError::Timing));
    assert!(workers
        .iter()
        .all(|w| w.failure() == Some(ExecutionError::Timing)));
}

#[test]
fn deadlines_are_selective_cancelable_and_single_use() {
    let (_run, mut host, workers) = setup(3);
    let clock = host.reader();
    let first = Duration::from_millis(1);
    for (index, at) in [first, first * 2, first].into_iter().enumerate() {
        assert!(clock.arm(index, at).unwrap());
    }
    clock.cancel(2);
    host.advance_to(first).unwrap();
    assert!(workers[0].take_wake());
    assert!(!workers[1].take_wake());
    host.advance_to(first * 3).unwrap();
    assert!(!workers[0].take_wake());
    assert!(workers[1].take_wake());
    assert!(!workers[2].take_wake());
}

#[test]
fn registration_racing_advance_never_loses_the_wake() {
    let (_run, mut host, workers) = setup(1);
    let clock = host.reader();
    let deadline = Duration::from_secs(1);
    std::thread::scope(|scope| {
        let advance = scope.spawn(|| host.advance_to(deadline).unwrap());
        let armed = clock.arm(0, deadline).unwrap();
        advance.join().unwrap();
        assert_eq!(armed, workers[0].take_wake());
        assert!(!clock.arm(0, deadline).unwrap());
    });
}

#[test]
fn close_and_run_exit_invalidate_only_their_own_readers() {
    let (run, host, _) = setup(1);
    let (_other, mut next, workers) = setup(1);
    let reader = host.reader();
    drop(run);
    assert_eq!(reader.now(), Err(ExecutionError::StaleIdentity));
    assert_eq!(next.reader().now(), Ok(Duration::ZERO));
    next.close();
    assert_eq!(next.reader().now(), Err(ExecutionError::StaleIdentity));
    assert_eq!(workers[0].failure(), Some(ExecutionError::StaleIdentity));
}

#[test]
fn worker_failure_reaches_readers_before_join_and_survives_close() {
    let (run, mut host, workers) = setup(2);
    let mut reader = host.reader();
    workers[1].latch(ExecutionError::Effect);
    assert_eq!(reader.sample(), Err(ExecutionError::Effect));
    assert_eq!(
        host.advance_to(Duration::from_secs(1)),
        Err(ExecutionError::Effect)
    );
    host.close();
    drop(run);
    assert_eq!(reader.now(), Err(ExecutionError::Effect));
}

#[test]
fn only_registration_enables_manual_time() {
    let (run, mut host) = ManualClock::new(ClockDomainId(7));
    let mut reader = host.reader();
    assert_eq!(reader.epoch(), None);
    assert_eq!(reader.sample(), Err(ExecutionError::StaleIdentity));
    assert_eq!(
        host.advance_to(Duration::ZERO),
        Err(ExecutionError::StaleIdentity)
    );
    run.bind(ExecutionEpoch(73), Arc::default()).unwrap();
    assert_eq!(reader.sample().unwrap().epoch, ExecutionEpoch(73));
    assert_eq!(reader.epoch(), Some(ExecutionEpoch(73)));
}

#[test]
fn a_controller_closed_before_registration_cannot_start_workers() {
    let (run, host) = ManualClock::new(ClockDomainId(7));
    drop(host);
    assert!(matches!(
        run.bind(ExecutionEpoch(1), Arc::default()),
        Err(ExecutionError::StaleIdentity)
    ));
}
