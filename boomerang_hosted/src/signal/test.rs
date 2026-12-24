//! Controlled registration and failure-broadcast checks for hosted signals.
use super::*;
use std::{
    sync::{mpsc, Arc},
    thread,
    time::Duration,
};

#[test]
fn repeated_publications_coalesce_without_hiding_wake_revision() {
    let signal = HostedSignal::default();
    let observed = signal.token();
    for _ in 0..1000 {
        signal.publish();
    }
    assert!(signal.take_wake());
    assert!(!signal.take_wake());
    assert_eq!(signal.register(observed), WaitRegistration::Ready);
    assert_eq!(signal.register(signal.token()), WaitRegistration::Armed);
    assert_eq!(signal.failure(), None);
}

#[test]
fn publication_between_registration_and_wait_cannot_be_lost() {
    let signal = HostedSignal::default();
    let consumer = signal.clone();
    let (registered_tx, registered_rx) = mpsc::sync_channel(0);
    let (published_tx, published_rx) = mpsc::sync_channel(0);
    let worker = thread::spawn(move || {
        let observed = consumer.token();
        assert_eq!(consumer.register(observed), WaitRegistration::Armed);
        registered_tx.send(()).unwrap();
        published_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        consumer.wait(observed, None);
        assert!(consumer.take_wake());
    });
    registered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    signal.publish();
    published_tx.send(()).unwrap();
    worker.join().unwrap();
}

#[test]
fn group_failure_wakes_independent_consumers_and_retains_first_cause() {
    let signals = HostedSignal::group(2);
    let first = signals[0].token();
    let second = signals[1].token();
    signals[0].publish();
    assert_eq!(signals[0].register(first), WaitRegistration::Ready);
    assert_eq!(signals[1].register(second), WaitRegistration::Armed);
    signals[1].latch(ExecutionError::Effect);
    signals[0].latch(ExecutionError::Platform);
    for signal in &signals {
        assert_eq!(signal.failure(), Some(ExecutionError::Effect));
        assert!(signal.take_wake());
        assert_eq!(signal.register(signal.token()), WaitRegistration::Ready);
    }
}

#[test]
fn exhausted_wake_revision_fails_the_group_without_wrapping() {
    let signals = HostedSignal::group(2);
    signals[0]
        .wake()
        .revision
        .store(u64::MAX, std::sync::atomic::Ordering::Relaxed);
    signals[0].publish();
    assert_eq!(signals[0].token(), WakeToken::new(u64::MAX));
    assert_eq!(
        signals[1].failure(),
        Some(ExecutionError::GenerationExhausted)
    );
    assert!(signals[1].take_wake());
}

#[test]
fn publication_releases_a_waiting_consumer_without_consuming_its_evidence() {
    let notification = Arc::new(Notification::default());
    let consumer = notification.clone();
    let (done, completed) = mpsc::channel();
    let (started, waiting) = mpsc::sync_channel(0);
    let deadline = Instant::now() + Duration::from_secs(5);
    let worker = thread::spawn(move || {
        let observed = consumer.token();
        assert!(!consumer.take());
        started.send(()).unwrap();
        consumer.wait(observed, Some(deadline));
        loop {
            let observed = consumer.token();
            if consumer.take() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "publication did not reach the sleeper"
            );
            consumer.wait(observed, Some(deadline));
        }
        done.send(()).unwrap();
    });
    waiting.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(notification.publish());
    let result = completed.recv_timeout(Duration::from_secs(5));
    worker.join().unwrap();
    assert!(result.is_ok());
}

#[test]
fn concurrent_publications_retain_their_revision_after_consumption() {
    let notification = Arc::new(Notification::default());
    let observed = notification.token();
    thread::scope(|scope| {
        for _ in 0..4 {
            let producer = &notification;
            scope.spawn(move || {
                for _ in 0..1000 {
                    assert!(producer.publish());
                }
            });
        }
    });
    assert_eq!(notification.token(), WakeToken::new(4000));
    assert!(notification.take());
    assert!(!notification.take());
    assert!(notification.ready(observed));
}
