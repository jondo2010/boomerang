//! Native thread setup for Enclave workers and their callback helpers.

/// Capture the caller's dispatcher before launch. Register on the new thread
/// before its first callback and retain producer ownership through cleanup.
pub(crate) fn prepare(worker: impl FnOnce() + Send) -> impl FnOnce() + Send {
    #[cfg(feature = "diagnostics")]
    let dispatch = tracing::dispatcher::get_default(Clone::clone);
    move || {
        #[cfg(feature = "diagnostics")]
        let _dispatch = tracing::dispatcher::set_default(&dispatch);
        #[cfg(feature = "bounded-tracing")]
        let _producer = tracing_bounded::prepare_current_thread();
        worker()
    }
}

#[cfg(all(test, feature = "bounded-tracing", feature = "parallel"))]
#[test]
fn callback_inherits_enclave_subscriber() {
    use tracing_bounded::{BoundedSubscriber, Config};
    let (subscriber, capture) = BoundedSubscriber::new(Config {
        targets: &["boomerang::coordination"],
        ..Config::default()
    })
    .unwrap();
    tracing::subscriber::with_default(subscriber, || {
        std::thread::spawn(prepare(|| {
            let pool = crate::ParallelWorkers::new(2).unwrap();
            pool.dispatch(&mut [()], |_| {
                tracing::info!(target: "boomerang::coordination", callback = true);
            });
        }))
        .join()
        .unwrap();
    });
    assert_eq!(capture.snapshot().len(), 1);
    assert_eq!(capture.lifecycle_loss().producer_admission.value, 0);
}

#[cfg(all(test, feature = "bounded-tracing"))]
#[test]
fn exhausted_producers_do_not_cancel_work() {
    let (subscriber, capture) = tracing_bounded::BoundedSubscriber::new(tracing_bounded::Config {
        producers: 1,
        ..Default::default()
    })
    .unwrap();
    let _guard = capture.prepare_current_thread().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    tracing::subscriber::with_default(subscriber, || {
        std::thread::spawn(prepare(move || tx.send(42).unwrap()))
            .join()
            .unwrap();
    });
    assert_eq!(rx.recv().unwrap(), 42);
    assert_eq!(capture.lifecycle_loss().producer_admission.value, 1);
}
