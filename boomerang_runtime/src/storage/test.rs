//! Storage-domain and generational ownership tests for the portable adapters.
//!
//! The tests verify initialized cardinality, borrowed backing, move-only rejection, and permanently retired generations.
//! They use concrete pools and tables rather than mocking the ownership boundary.
use super::*;
use core::{cell::Cell, mem::MaybeUninit};
/// Move-only test value whose destruction increments a shared counter.
struct Value<'a>(#[doc = "Shared destruction counter borrowed by the test value."] &'a Cell<u32>);
impl Drop for Value<'_> {
    /// Increments the shared destruction counter when the move-only value is released.
    fn drop(&mut self) {
        self.0.set(self.0.get() + 1);
    }
}
/// Verifies that capacity rejection returns move only ownership.
#[test]
fn capacity_rejection_returns_move_only_ownership() {
    let drops = Cell::new(0);
    let rows = inline_table::<PayloadSlot, _, 1>(1, |_| Slot::default()).unwrap();
    let mut pool = Pool::new(ExecutionEpoch(1), rows).unwrap();
    let id = pool.insert(Value(&drops)).ok().unwrap();
    let (_, rejected) = pool.insert(Value(&drops)).err().unwrap();
    assert_eq!(drops.get(), 0);
    drop(rejected);
    assert_eq!(drops.get(), 1);
    drop(pool.take(id).unwrap());
    assert_eq!(drops.get(), 2);
    assert!(pool.take(id).is_err());
    let _ = pool.insert(Value(&drops));
    drop(pool);
    assert_eq!(drops.get(), 3);
}
/// Verifies that borrowed and inline tables check domain capacity.
#[test]
fn borrowed_and_inline_tables_check_domain_capacity() {
    assert!(inline_table::<PayloadSlot, _, 1>(2, |_| 0).is_err());
    let mut slots: [MaybeUninit<u8>; 2] = [MaybeUninit::uninit(); 2];
    let table =
        borrowed_table::<PayloadSlot, _>(BorrowedStorage::new(&mut slots), 2, |k| k.as_u32() as u8)
            .unwrap();
    assert_eq!(table.view()[PayloadSlot::new(1)], 1);
}
/// Verifies that retired generations never wrap.
#[test]
fn retired_generations_never_wrap() {
    let rows = inline_table::<PayloadSlot, _, 1>(1, |_| Slot::<u8> {
        generation: u64::MAX,
        released: 0,
        value: None,
    })
    .unwrap();
    let mut pool = Pool::new(ExecutionEpoch(1), rows).unwrap();
    assert_eq!(
        pool.insert(9),
        Err((ExecutionError::GenerationExhausted, 9))
    );
}

/// Checks shared payload capacity, ownership, and generation limits across direct replacements.
#[test]
fn current_port_replacement_accounts_for_pooled_values() {
    let drops = Cell::new(0);
    let rows = inline_table::<PayloadSlot, _, 2>(2, |_| Slot::default()).unwrap();
    let mut pool = PayloadPool::new(ExecutionEpoch(1), rows).unwrap();
    let mut slot = CurrentPorts::<_, 2, 1>::default();
    slot.0[0].generation = u64::MAX - 2;

    assert!(slot.has_generations(PortIndex::new(2), 2));
    let first = pool
        .set_current_port(&mut slot, PortIndex::new(2), Value(&drops))
        .ok()
        .unwrap();
    assert!(!slot.has_generations(PortIndex::new(2), 2));
    let queued = pool.insert(9).unwrap();
    assert!(!pool.has_capacity(1));
    let rejected = pool
        .set_current_port(&mut slot, PortIndex::new(2), Value(&drops))
        .err()
        .unwrap();
    assert_eq!(drops.get(), 0);
    drop(rejected);
    assert_eq!(pool.take(queued).unwrap(), 9);

    let second = pool
        .set_current_port(&mut slot, PortIndex::new(2), Value(&drops))
        .ok()
        .unwrap();
    assert_eq!(drops.get(), 2);
    assert!(pool
        .get_current_port(&slot, PortIndex::new(2), &first)
        .is_none());
    assert!(matches!(
        pool.take_current_port(&mut slot, first),
        Err(ExecutionError::StaleIdentity)
    ));
    assert!(pool.has_capacity(1));
    assert!(!pool.has_capacity(2));
    assert!(!slot.has_generations(PortIndex::new(2), 1));
    assert!(pool
        .get_current_port(&slot, PortIndex::new(2), &second)
        .is_some());

    let wrong_port = CurrentPorts::<u8, 3, 1>::default();
    assert!(pool
        .get_current_port(&wrong_port, PortIndex::new(2), &second)
        .is_none());
    let foreign_rows = inline_table::<PayloadSlot, _, 2>(2, |_| Slot::<u8>::default()).unwrap();
    let foreign = PayloadPool::new(ExecutionEpoch(7), foreign_rows).unwrap();
    assert!(foreign
        .get_current_port(&slot, PortIndex::new(2), &second)
        .is_none());
    drop(pool.take_current_port(&mut slot, second).unwrap());
    assert_eq!(drops.get(), 3);
    assert!(pool.has_capacity(2));
}

/// Publishes into a machine row while preserving a rejected value and a prior pooled release.
#[test]
fn direct_port_destination_replaces_the_row_without_losing_payload_ownership() {
    let epoch = ExecutionEpoch(1);
    let port = PortIndex::new(2);
    let pooled_drops = Cell::new(0);
    let direct_drops = Cell::new(0);
    let rows = inline_table::<PayloadSlot, _, 2>(2, |_| Slot::default()).unwrap();
    let mut pool = PayloadPool::new(epoch, rows).unwrap();
    let mut row = Some(pool.insert(Value(&pooled_drops)).ok().unwrap());
    let mut release = None;
    let mut slot = CurrentPorts::<_, 2, 1>::default();

    let (error, value) =
        CurrentPortDestination::new(epoch, PortIndex::new(3), &mut row, &mut release)
            .install(&mut pool, &mut slot, Value(&direct_drops))
            .err()
            .unwrap();
    assert_eq!(error, ExecutionError::StaleIdentity);
    assert_eq!(direct_drops.get(), 0);
    assert!(slot.value(PortIndex::new(2)).is_none());
    assert!(release.is_none());
    assert!(pool.get(row.as_ref().unwrap()).is_ok());

    let published = CurrentPortDestination::new(epoch, port, &mut row, &mut release)
        .install(&mut pool, &mut slot, value)
        .ok()
        .unwrap();
    assert!(!published.destroyed_value());
    assert!(pool
        .get_current_port(&slot, PortIndex::new(2), row.as_ref().unwrap())
        .is_some());
    assert_eq!(pooled_drops.get(), 0);
    assert_eq!(direct_drops.get(), 0);
    drop(pool.take(release.take().unwrap()).ok().unwrap());
    assert_eq!(pooled_drops.get(), 1);

    let published = CurrentPortDestination::new(epoch, port, &mut row, &mut release)
        .install(&mut pool, &mut slot, Value(&direct_drops))
        .ok()
        .unwrap();
    assert!(published.destroyed_value());
    assert!(release.is_none());
    assert_eq!(direct_drops.get(), 1);
    drop(
        pool.take_current_port(&mut slot, row.take().unwrap())
            .unwrap(),
    );
    assert_eq!(direct_drops.get(), 2);
    assert!(pool.has_capacity(2));
}
