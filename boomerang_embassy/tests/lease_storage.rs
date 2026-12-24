//! Checks that cross-thread lease drop returns bounded capacity only after final use.
#![deny(clippy::missing_docs_in_private_items)]

use boomerang_embassy::{EmbassyLeaseBacking, EmbassyLeaseStorage};
use boomerang_runtime::{error::ExecutionError, storage::LeaseStorage, time::ExecutionEpoch};
use core::sync::atomic::{AtomicUsize, Ordering};
use critical_section as _;

/// Move-only payload with a record of its final destruction.
struct Payload<'a> {
    /// Counter shared by the test and payload destructor.
    drops: &'a AtomicUsize,
}

impl Drop for Payload<'_> {
    fn drop(&mut self) {
        self.drops.fetch_add(1, Ordering::Relaxed);
    }
}

/// Source drop preserves the peer token. Peer drop releases the value and frees its slot.
#[test]
fn retained_peer_token_controls_payload_lifetime() {
    /// The capacity of one cell makes each premature release observable.
    type Storage = EmbassyLeaseStorage<1>;
    let drops = Box::leak(Box::new(AtomicUsize::new(0)));
    let backing = EmbassyLeaseBacking::new(ExecutionEpoch(1)).unwrap();
    let pool = Box::leak(Box::new(backing)).bind().unwrap();
    let source = Storage::insert(&pool, Payload { drops }).ok().unwrap();
    let peer = Storage::retain(&source).unwrap();
    assert!(core::ptr::eq(source.as_ref(), peer.as_ref()));
    drop(source);
    let (error, unaccepted) = Storage::insert(&pool, Payload { drops }).err().unwrap();
    assert_eq!(
        error,
        ExecutionError::Capacity {
            resource: "route payloads"
        }
    );
    assert_eq!(drops.load(Ordering::Relaxed), 0);
    std::thread::spawn(move || drop(peer)).join().unwrap();
    assert_eq!(drops.load(Ordering::Relaxed), 1);
    drop(Storage::insert(&pool, unaccepted).ok().unwrap());
    assert_eq!(drops.load(Ordering::Relaxed), 2);
}
