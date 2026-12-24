//! Exercises the same dense map lifecycle across storage adapters.

use core::mem::MaybeUninit;

use super::{BorrowedStorage, InlineStorage, Storage, TinyMapBuilder};
use crate::{Key, TinyMapError};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct TwoKey(usize);

impl From<usize> for TwoKey {
    fn from(value: usize) -> Self {
        Self(value)
    }
}

impl Key for TwoKey {
    const MAX_LEN: usize = 2;

    fn index(&self) -> usize {
        self.0
    }
}

struct EmptyExact;

impl Iterator for EmptyExact {
    type Item = u16;

    fn next(&mut self) -> Option<Self::Item> {
        None
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (1, Some(1))
    }
}

impl ExactSizeIterator for EmptyExact {
    fn len(&self) -> usize {
        1
    }
}

fn exercise_dense_lifecycle<B: Storage<u16>>(mut map: TinyMapBuilder<TwoKey, u16, B>) {
    let first = map.try_insert(10).unwrap();
    assert_eq!(
        map.try_extend_exact(EmptyExact),
        Err(TinyMapError::ExactLength {
            expected: 1,
            actual: 0
        })
    );
    assert_eq!(map.len(), 1);

    let tail = map.try_extend_exact([20].into_iter()).unwrap();
    assert_eq!(
        map.try_insert(30),
        Err(TinyMapError::Capacity {
            limit: 2,
            requested: 3
        })
    );

    let mut sealed = map.seal();
    assert_eq!(sealed.as_ref().get(first), Some(&10));
    assert_eq!(
        sealed.as_ref().get_span(tail).unwrap().start_key(),
        Some(TwoKey(1))
    );
    *sealed.as_mut().get_mut(TwoKey(1)).unwrap() = 21;
    assert_eq!(sealed.as_ref().get(TwoKey(1)), Some(&21));
}

#[test]
fn inline_backing_passes_the_dense_lifecycle_suite() {
    exercise_dense_lifecycle(TinyMapBuilder::<TwoKey, u16, InlineStorage<u16, 3>>::inline());
}

#[test]
fn caller_backing_passes_the_dense_lifecycle_suite() {
    let mut slots = [const { MaybeUninit::<u16>::uninit() }; 3];
    exercise_dense_lifecycle(TinyMapBuilder::<TwoKey, u16, _>::borrowed(
        BorrowedStorage::new(&mut slots),
    ));
}

#[cfg(feature = "alloc")]
#[test]
fn heap_backing_passes_the_dense_lifecycle_suite() {
    exercise_dense_lifecycle(TinyMapBuilder::<TwoKey, u16, _>::heap());
}
