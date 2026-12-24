//! Native leases release capacity on drop and retain payloads across owner destruction.

use crate::OwnedLeasePool;
use boomerang_runtime::time::ExecutionEpoch;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

#[test]
fn lease_drop_reuses_capacity_and_tokens_outlive_the_pool() {
    struct Value(Arc<AtomicUsize>);
    impl Drop for Value {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    let drops = Arc::new(AtomicUsize::new(0));
    let pool = OwnedLeasePool::<Value, 1>::new(ExecutionEpoch(9)).unwrap();
    let first = pool.insert(Value(drops.clone())).ok().unwrap();
    let address = first.get() as *const Value;
    drop(first);
    assert_eq!(drops.load(Ordering::SeqCst), 1);
    let next = pool.insert(Value(drops.clone())).ok().unwrap();
    assert_eq!(next.get() as *const Value, address);
    let retained = pool.retain(&next).unwrap();
    drop(pool);
    drop(next);
    assert_eq!(drops.load(Ordering::SeqCst), 1);
    std::thread::spawn(move || {
        assert_eq!(retained.get().0.load(Ordering::SeqCst), 1);
        drop(retained);
    })
    .join()
    .unwrap();
    assert_eq!(drops.load(Ordering::SeqCst), 2);
}
