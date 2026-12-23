//! Native handoff retains canonical capacity and selects failure before value destruction.

use super::*;
use crate::test_support::images;
use crate::SharedGate;
use boomerang_runtime::{
    error::AdmissionError,
    execution::{ingress::IngressBacking, input::InputError},
    sched::admission::AdmissionExt,
    time::{ClockSample, ExecutionEpoch},
};
use boomerang_runtime_types::image::ActionIndex;
use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

/// Move-only value whose destructor observes runtime state outside the admission gate.
struct Value {
    /// Authored value identity retained on rejection.
    id: u32,
    /// Observable destructor behavior supplied by the test.
    release: Option<Box<dyn FnOnce() + Send>>,
}
impl Drop for Value {
    fn drop(&mut self) {
        if let Some(release) = self.release.take() {
            release();
        }
    }
}

type Gate = SharedGate<IngressBacking<'static, Value, 2, 1>>;

fn setup() -> (Gate, Inbox<Gate>, InputSender<Gate>, HostedSignal) {
    let signal = HostedSignal::default();
    let gate =
        SharedGate::new(IngressBacking::new(images::native(), images::profile().epoch).unwrap());
    let (inbox, sender) = Inbox::new(
        gate.clone(),
        signal.clone(),
        crate::diagnostics().scope("input", images::profile().epoch),
    );
    (gate, inbox, sender, signal)
}

fn sample() -> ClockSample {
    ClockSample {
        epoch: images::profile().epoch,
        elapsed: Duration::ZERO,
    }
}

#[test]
fn queued_validation_failure_precedes_cancellation_and_value_destruction() {
    let (mut gate, mut inbox, mut sender, signal) = setup();
    let observed = signal.clone();
    let mut inspected_gate = gate.clone();
    let drops = Arc::new(AtomicUsize::new(0));
    let released = drops.clone();
    sender
        .reserve(ActionIndex::new(0))
        .unwrap()
        .publish(
            ClockSample {
                epoch: ExecutionEpoch(999),
                ..sample()
            },
            Value {
                id: 7,
                release: Some(Box::new(move || {
                    assert_eq!(observed.failure(), Some(ExecutionError::StaleIdentity));
                    assert_eq!(inspected_gate.outstanding(), 0);
                    released.fetch_add(1, Ordering::Relaxed);
                })),
            },
        )
        .ok()
        .expect("inbox acceptance");
    assert_eq!(gate.outstanding(), 1);
    assert_eq!(drops.load(Ordering::Relaxed), 0);
    assert_eq!(inbox.receive(&signal), Err(ExecutionError::StaleIdentity));
    assert_eq!(gate.outstanding(), 0);
    assert_eq!(drops.load(Ordering::Relaxed), 1);
}

#[test]
fn receiver_retirement_cancels_queued_values_and_rejects_a_late_reserved_publication() {
    #[cfg(feature = "bounded-tracing")]
    let (subscriber, capture) =
        tracing_bounded::BoundedSubscriber::new(Default::default()).unwrap();
    #[cfg(feature = "bounded-tracing")]
    let _producer = capture.prepare_current_thread().unwrap();
    #[cfg(feature = "bounded-tracing")]
    let _subscriber = tracing::subscriber::set_default(subscriber);
    let (mut gate, inbox, mut sender, signal) = setup();
    let drops = Arc::new(AtomicUsize::new(0));
    let released = drops.clone();
    sender
        .reserve(ActionIndex::new(0))
        .unwrap()
        .publish(
            sample(),
            Value {
                id: 1,
                release: Some(Box::new(move || {
                    released.fetch_add(1, Ordering::Relaxed);
                })),
            },
        )
        .ok()
        .expect("inbox acceptance");
    let reserved = sender.reserve(ActionIndex::new(0)).unwrap();
    assert_eq!(gate.outstanding(), 2);
    drop(inbox);
    assert_eq!(gate.outstanding(), 1);
    assert_eq!(drops.load(Ordering::Relaxed), 1);
    let rejected = reserved
        .publish(
            sample(),
            Value {
                id: 2,
                release: None,
            },
        )
        .unwrap_err();
    assert_eq!(
        rejected.cause,
        InputError::Admission(AdmissionError::Closed)
    );
    assert_eq!(rejected.value.id, 2);
    #[cfg(feature = "bounded-tracing")]
    {
        let rows = capture.snapshot();
        let rejection = rows
            .iter()
            .find(|r| {
                r.fields.iter().any(|f| {
                    f.name == "reason" && f.value == tracing_bounded::Value::Str("closed".into())
                })
            })
            .expect("missing transport rejection");
        assert!(!rejection.fields.iter().any(|f| f.name.starts_with("tag_")));
    }
    assert_eq!(gate.outstanding(), 0);
    assert!(signal.failure().is_none());
}
