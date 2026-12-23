//! Proves overlap in the example's generated Computation reactions.
#![deny(clippy::missing_docs_in_private_items)]

use std::{
    sync::{Condvar, Mutex},
    time::Duration,
};

/// Arrival count and wake for the first sample.
static FIRST_BATCH: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());

/// Requires all four reactions for the first sample to overlap.
pub(super) fn rendezvous(sample: u32) {
    if sample != 1 {
        return;
    }
    let (arrivals, ready) = &FIRST_BATCH;
    let mut count = arrivals.lock().unwrap();
    *count += 1;
    ready.notify_all();
    let (count, _) = ready
        .wait_timeout_while(count, Duration::from_secs(5), |count| *count < 4)
        .unwrap();
    assert_eq!(*count, 4, "computation reactions did not overlap");
}

/// Runs the production registration path with the test rendezvous enabled.
#[test]
fn independent_computations_overlap() {
    super::run(4).unwrap();
    assert_eq!(*FIRST_BATCH.0.lock().unwrap(), 4);
}
