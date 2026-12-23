//! Bounded shared ownership without payload cloning.
use super::*;
use core::cell::Cell;

mod backing {
    use crate::{
        error::ExecutionError,
        storage::{LeaseBacking, LeaseGate, LeaseOwner, LeaseState},
        time::ExecutionEpoch,
    };
    use core::cell::RefCell;
    use std::rc::Rc;

    struct Gate<const N: usize>(RefCell<LeaseState<N>>);
    impl<const N: usize> LeaseGate<N> for Gate<N> {
        fn with<R>(&self, operation: impl FnOnce(&mut LeaseState<N>) -> R) -> R {
            operation(&mut self.0.borrow_mut())
        }
    }

    #[test]
    fn borrowed_backing_retains_move_only_values_after_owner_drop() {
        let drops = core::cell::Cell::new(0);
        let mut backing = LeaseBacking::<super::Value<'_>, 1, _>::new(ExecutionEpoch(9), |state| {
            Gate(RefCell::new(state))
        })
        .unwrap();
        let (first, second) = {
            let owner = LeaseOwner::borrowed(&mut backing).unwrap();
            let first = owner.insert(super::Value(&drops)).ok().unwrap();
            let second = owner.clone().retain(&first).unwrap();
            assert!(!owner.is_idle());
            (first, second)
        };
        assert_eq!(first.get().0.get(), 0);
        assert!(first.release().ok().unwrap().is_none());
        let value = second.release().ok().unwrap().unwrap();
        assert_eq!(drops.get(), 0);
        drop(value);
        assert_eq!(drops.get(), 1);
    }

    #[test]
    fn foreign_owner_rejection_returns_the_readable_token() {
        let mut a =
            LeaseBacking::<u32, 1, _>::new(ExecutionEpoch(9), |s| Gate(RefCell::new(s))).unwrap();
        let mut b =
            LeaseBacking::<u32, 1, _>::new(ExecutionEpoch(9), |s| Gate(RefCell::new(s))).unwrap();
        let a = LeaseOwner::borrowed(&mut a).unwrap();
        let b = LeaseOwner::borrowed(&mut b).unwrap();
        let token = a.insert(37).unwrap();
        assert!(matches!(
            b.retain(&token),
            Err(ExecutionError::StaleIdentity)
        ));
        let (error, token) = b.release(token).unwrap_err();
        assert_eq!(error, ExecutionError::StaleIdentity);
        assert_eq!(*token.get(), 37);
        assert_eq!(a.release(token).unwrap(), Some(37));
        assert!(a.is_idle());
    }

    #[test]
    fn borrowed_backing_rejects_a_second_binding() {
        let mut backing =
            LeaseBacking::<u32, 1, _>::new(ExecutionEpoch(9), |s| Gate(RefCell::new(s))).unwrap();
        {
            let _owner = LeaseOwner::borrowed(&mut backing).unwrap();
        }
        assert!(matches!(
            LeaseOwner::borrowed(&mut backing),
            Err(ExecutionError::StaleIdentity)
        ));
    }

    struct SharedGate<const N: usize>(Rc<RefCell<LeaseState<N>>>);
    impl<const N: usize> LeaseGate<N> for SharedGate<N> {
        fn with<R>(&self, operation: impl FnOnce(&mut LeaseState<N>) -> R) -> R {
            operation(&mut self.0.borrow_mut())
        }
    }

    #[test]
    fn swapped_opaque_states_reject_mutation_without_damaging_live_values() {
        let mut a_state = None;
        let mut b_state = None;
        let mut a = LeaseBacking::<u32, 1, _>::new(ExecutionEpoch(9), |s| {
            let state = Rc::new(RefCell::new(s));
            a_state = Some(state.clone());
            SharedGate(state)
        })
        .unwrap();
        let mut b = LeaseBacking::<u32, 1, _>::new(ExecutionEpoch(9), |s| {
            let state = Rc::new(RefCell::new(s));
            b_state = Some(state.clone());
            SharedGate(state)
        })
        .unwrap();
        let a_state = a_state.unwrap();
        let b_state = b_state.unwrap();
        let a = LeaseOwner::borrowed(&mut a).unwrap();
        let b = LeaseOwner::borrowed(&mut b).unwrap();
        let first = a.insert(11).unwrap();
        let extra = a.retain(&first).unwrap();
        let second = b.insert(22).unwrap();
        core::mem::swap(&mut *a_state.borrow_mut(), &mut *b_state.borrow_mut());
        assert_eq!(
            a.insert(33).unwrap_err(),
            (ExecutionError::StaleIdentity, 33)
        );
        assert!(matches!(
            a.retain(&first),
            Err(ExecutionError::StaleIdentity)
        ));
        let (error, first) = a.release(first).unwrap_err();
        assert_eq!(error, ExecutionError::StaleIdentity);
        let (error, extra) = extra.release().unwrap_err();
        assert_eq!(error, ExecutionError::StaleIdentity);
        assert!(!a.is_idle());
        assert!(!b.is_idle());
        // A live read requires no metadata access, including while the gate remains borrowed.
        let held = a_state.borrow_mut();
        assert_eq!(*first.get(), 11);
        assert_eq!(*second.get(), 22);
        drop(held);
        core::mem::swap(&mut *a_state.borrow_mut(), &mut *b_state.borrow_mut());
        assert_eq!(first.release().unwrap(), None);
        assert_eq!(extra.release().unwrap(), Some(11));
        assert_eq!(second.release().unwrap(), Some(22));
        assert!(a.is_idle());
        assert!(b.is_idle());
    }

    #[test]
    fn final_value_destruction_runs_after_metadata_access() {
        struct Value(Rc<RefCell<LeaseState<1>>>);
        impl Drop for Value {
            fn drop(&mut self) {
                assert!(self.0.try_borrow_mut().is_ok());
            }
        }
        let mut state = None;
        let mut backing = LeaseBacking::<Value, 1, _>::new(ExecutionEpoch(9), |s| {
            let gate = Rc::new(RefCell::new(s));
            state = Some(gate.clone());
            SharedGate(gate)
        })
        .unwrap();
        let owner = LeaseOwner::borrowed(&mut backing).unwrap();
        let token = owner.insert(Value(state.unwrap())).ok().unwrap();
        let value = token.release().ok().unwrap().unwrap();
        drop(value);
    }
}

struct Value<'a>(&'a Cell<u32>);
impl Drop for Value<'_> {
    fn drop(&mut self) {
        self.0.set(self.0.get() + 1);
    }
}

#[test]
fn fanout_reclaims_the_move_only_value_after_the_last_lease() {
    let drops = Cell::new(0);
    let mut arena = LeaseArena::<_, 1>::default();
    let mut pool = LeasePool::new(ExecutionEpoch(7), &mut arena).unwrap();
    let first = pool.insert(Value(&drops)).ok().unwrap();
    let second = pool.retain(&first).unwrap();
    assert!(core::ptr::eq(first.get(), second.get()));
    let (_, rejected) = pool.insert(Value(&drops)).err().unwrap();
    drop(rejected);
    assert_eq!(drops.get(), 1);
    assert!(pool.release(first).ok().unwrap().is_none());
    assert_eq!(drops.get(), 1);
    let reclaimed = pool.release(second).ok().unwrap().unwrap();
    assert_eq!(
        drops.get(),
        1,
        "reclamation returns ownership before destruction"
    );
    drop(reclaimed);
    assert_eq!(drops.get(), 2);
    assert!(pool.insert(Value(&drops)).is_ok());
}

#[test]
fn foreign_pool_cannot_read_or_release_a_live_lease() {
    let mut first = LeaseArena::<_, 1>::default();
    let mut second = LeaseArena::<_, 1>::default();
    let mut source = LeasePool::new(ExecutionEpoch(1), &mut first).unwrap();
    let mut other = LeasePool::new(ExecutionEpoch(1), &mut second).unwrap();
    let lease = source.insert(11).unwrap();
    let unrelated = other.insert(22).unwrap();
    assert!(matches!(
        other.retain(&lease),
        Err(ExecutionError::StaleIdentity)
    ));
    let (error, lease) = other.release(lease).unwrap_err();
    assert_eq!(error, ExecutionError::StaleIdentity);
    assert_eq!(source.release(lease).unwrap(), Some(11));
    assert_eq!(other.release(unrelated).unwrap(), Some(22));
}

#[test]
fn immutable_reads_continue_while_another_thread_updates_lease_metadata() {
    let mut arena = LeaseArena::<u32, 1>::default();
    let pool = std::sync::Mutex::new(LeasePool::new(ExecutionEpoch(1), &mut arena).unwrap());
    let first = pool.lock().unwrap().insert(37).unwrap();
    std::thread::scope(|threads| {
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (resume_tx, resume_rx) = std::sync::mpsc::channel();
        let first_ref = &first;
        let pool_ref = &pool;
        let reader = threads.spawn(move || {
            let value = first_ref.get();
            assert!(
                pool_ref.try_lock().is_ok(),
                "immutable reads retain no pool gate"
            );
            ready_tx.send(()).unwrap();
            resume_rx.recv().unwrap();
            assert_eq!(*value, 37);
        });
        ready_rx.recv().unwrap();
        let second = pool.lock().unwrap().retain(&first).unwrap();
        assert!(pool.lock().unwrap().release(second).unwrap().is_none());
        resume_tx.send(()).unwrap();
        reader.join().unwrap();
    });
    assert_eq!(pool.lock().unwrap().release(first).unwrap(), Some(37));
}

#[test]
fn metadata_pool_destruction_preserves_a_readable_token() {
    let drops = Cell::new(0);
    let mut arena = LeaseArena::<_, 1>::default();
    {
        let lease = {
            let mut pool = LeasePool::new(ExecutionEpoch(1), &mut arena).unwrap();
            pool.insert(Value(&drops)).ok().unwrap()
        };
        assert_eq!(lease.get().0.get(), 0);
    }
    assert_eq!(drops.get(), 0);
    drop(arena);
    assert_eq!(drops.get(), 1);
}

#[test]
fn lease_reference_and_generation_exhaustion_preserve_original_ownership() {
    let mut arena = LeaseArena::<u32, 1>::default();
    let mut pool = LeasePool::new(ExecutionEpoch(1), &mut arena).unwrap();
    let lease = pool.insert(9).unwrap();
    let slot = PayloadSlot::new(0);
    pool.metadata.slots.as_mut()[slot].references = u32::MAX;
    assert!(matches!(
        pool.retain(&lease),
        Err(ExecutionError::GenerationExhausted)
    ));
    assert_eq!(*lease.get(), 9);
    pool.metadata.slots.as_mut()[slot].references = 1;
    assert_eq!(pool.release(lease).unwrap(), Some(9));
    pool.metadata.slots.as_mut()[slot].generation = u64::MAX;
    let (error, original) = pool.insert(17).unwrap_err();
    assert_eq!(error, ExecutionError::GenerationExhausted);
    assert_eq!(original, 17);
}

mod owned_backing {
    use super::*;
    use crate::storage::{LeaseBacking, LeaseGate, LeaseOwner, LeaseState};
    use std::boxed::Box;
    use std::sync::{Arc, Mutex};

    struct NativeLeaseGate<const N: usize>(Mutex<LeaseState<N>>);
    impl<const N: usize> LeaseGate<N> for NativeLeaseGate<N> {
        fn with<R>(&self, operation: impl FnOnce(&mut LeaseState<N>) -> R) -> R {
            operation(&mut self.0.lock().unwrap())
        }
    }
    type Backing = LeaseBacking<u32, 1, NativeLeaseGate<1>>;
    fn backing() -> Arc<Backing> {
        Arc::new(Backing::new(ExecutionEpoch(9), |s| NativeLeaseGate(Mutex::new(s))).unwrap())
    }

    #[test]
    fn public_lease_token_retains_backing_after_owner_drop() {
        let owner = LeaseOwner::bind(backing(), Arc::get_mut).ok().unwrap();
        let token = owner.insert(37).unwrap();
        drop(owner);
        std::thread::spawn(move || {
            assert_eq!(*token.get(), 37);
            assert_eq!(token.release().unwrap(), Some(37));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn shared_owners_cannot_bind_another_metadata_owner() {
        let owner = backing();
        let alias = owner.clone();
        let (error, original) = LeaseOwner::bind(owner, Arc::get_mut).err().unwrap();
        assert_eq!(error, ExecutionError::StaleIdentity);
        assert!(Arc::ptr_eq(&alias, &original));
        drop(alias);
        assert!(LeaseOwner::bind(original, Arc::get_mut).is_ok());
    }

    #[test]
    fn bind_rejects_a_replacement_unique_target() {
        fn replace(owner: &mut Arc<Backing>) -> Option<&mut Backing> {
            *owner = backing();
            Arc::get_mut(owner)
        }
        assert!(matches!(
            LeaseOwner::bind(backing(), replace),
            Err((ExecutionError::StaleIdentity, _))
        ));
    }

    #[test]
    fn bind_rejects_a_projection_after_owner_replacement() {
        fn replace(owner: &mut Arc<Backing>) -> Option<&mut Backing> {
            let original = core::mem::replace(owner, backing());
            // Intentional fixture leak supplies a valid unique reference after the owner changes targets.
            Arc::get_mut(Box::leak(Box::new(original)))
        }
        assert!(matches!(
            LeaseOwner::bind(backing(), replace),
            Err((ExecutionError::StaleIdentity, _))
        ));
    }
}
