//! Checks key limits, atomic extension and typed access to dense values.

use std::cell::Cell;

use crate::{key_type, DefaultKey, Key};

use super::*;

key_type!(pub TestKey);

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct TwoKey(u8);

impl From<usize> for TwoKey {
    fn from(value: usize) -> Self {
        Self(value.try_into().expect("test key index fits u8"))
    }
}

impl Key for TwoKey {
    const MAX_LEN: usize = 2;

    fn index(&self) -> usize {
        usize::from(self.0)
    }
}

#[test]
fn fallible_insertion_stops_before_exceeding_the_key_domain() {
    let mut map = TinyMap::<TwoKey, _>::new();

    assert_eq!(map.try_insert(10).unwrap(), TwoKey(0));
    assert_eq!(map.try_insert(20).unwrap(), TwoKey(1));
    let error = map.try_insert(30).unwrap_err();

    assert_eq!(error.max_len(), 2);
    assert_eq!(error.attempted_len(), 3);
    assert_eq!(map.values().copied().collect::<Vec<_>>(), vec![10, 20]);
}

#[test]
fn failed_key_aware_insertion_does_not_call_the_value_factory() {
    let mut map = TinyMap::<TwoKey, _>::try_from_iter([10, 20]).unwrap();
    let called = Cell::new(false);

    let error = map
        .try_insert_with_key(|_| {
            called.set(true);
            30
        })
        .unwrap_err();

    assert_eq!(error.attempted_len(), 3);
    assert!(!called.get());
}

#[test]
fn exact_extension_is_atomic_and_returns_the_allocated_span() {
    let mut map = TinyMap::<TwoKey, _>::new();

    let span = map.try_extend_exact([10, 20]).unwrap();
    assert_eq!(span, crate::IndexSpan::new(0, 2));

    let mut map = TinyMap::<TwoKey, _>::new();
    map.try_insert(10).unwrap();
    let error = map.try_extend_exact([20, 30]).unwrap_err();
    assert_eq!(error.attempted_len(), 3);
    assert_eq!(map.values().copied().collect::<Vec<_>>(), vec![10]);

    let mut generated = Vec::new();
    let mut map = TinyMap::<TwoKey, _>::new();
    let span = map
        .try_extend_exact_with_key([10, 20], |key, value| {
            generated.push(key);
            value + key.index()
        })
        .unwrap();
    assert_eq!(span, crate::IndexSpan::new(0, 2));
    assert_eq!(generated, vec![TwoKey(0), TwoKey(1)]);
    assert_eq!(map.values().copied().collect::<Vec<_>>(), vec![10, 21]);
}

#[test]
fn fallible_collection_rejects_an_unrepresentable_dense_table() {
    let error = TinyMap::<TwoKey, _>::try_from_iter([10, 20, 30]).unwrap_err();

    assert_eq!(error.max_len(), 2);
    assert_eq!(error.attempted_len(), 3);
}

#[test]
fn test_insert_and_get() {
    let mut map = TinyMap::<TestKey, _>::new();
    let key1 = map.insert(10);
    let key2 = map.insert(20);

    assert_eq!(key1, TestKey::new(0));
    assert_eq!(key2.as_u32(), 1);
    assert_eq!(map[key1], 10);
    assert_eq!(map[key2], 20);

    assert_eq!(map.get(key1), Some(&10));
    assert_eq!(map.get(key2), Some(&20));
    assert_eq!(map.get(TestKey::from(2)), None);
}

#[test]
fn owned_map_exposes_a_borrowed_typed_view() {
    let map = [10, 20, 30].into_iter().collect::<TinyMap<DefaultKey, _>>();

    let view = map.as_view();

    assert_eq!(view[DefaultKey(1)], 20);
    assert_eq!(view.get(DefaultKey(3)), None);
}

#[test]
fn test_len_and_is_empty() {
    let mut map = TinyMap::<TestKey, i32>::default();
    assert_eq!(map.len(), 0);
    assert!(map.is_empty());

    map.insert(10);
    assert_eq!(map.len(), 1);
    assert!(!map.is_empty());
}

#[test]
fn test_keys() {
    let mut map = TinyMap::<TestKey, i32>::default();
    let key0 = map.insert(10);
    let key1 = map.insert(20);

    let keys: Vec<_> = map.keys().collect();
    assert_eq!(keys, vec![key0, key1]);
}

#[test]
fn test_values() {
    let mut map = TinyMap::<TestKey, i32>::default();
    map.insert(10);
    map.insert(20);

    let values: Vec<_> = map.values().collect();
    assert_eq!(values, vec![&10, &20]);
}

#[test]
fn test_values_mut() {
    let mut map = TinyMap::<TestKey, i32>::default();
    let key0 = map.insert(10);
    let key1 = map.insert(20);

    for value in map.values_mut() {
        *value *= 2;
    }

    assert_eq!(map[key0], 20);
    assert_eq!(map[key1], 40);
}

#[test]
fn test_iter() {
    let mut map = TinyMap::<TestKey, i32>::default();
    let key0 = map.insert(10);
    let key1 = map.insert(20);

    let entries: Vec<_> = map.iter().collect();
    assert_eq!(entries, vec![(key0, &10), (key1, &20)]);
}

#[test]
fn test_from_iter() {
    let values = vec![10, 20, 30];
    let map: TinyMap<TestKey, _> = values.into_iter().collect();

    assert_eq!(map[TestKey::from(0)], 10);
    assert_eq!(map[TestKey::from(1)], 20);
    assert_eq!(map[TestKey::from(2)], 30);
}

#[test]
fn test_into_iter() {
    let mut map = TinyMap::<TestKey, i32>::default();
    map.insert(10);
    map.insert(20);

    let entries: Vec<_> = map.into_iter().collect();
    assert_eq!(
        entries,
        vec![(TestKey::from(0), 10), (TestKey::from(1), 20)]
    );
}
