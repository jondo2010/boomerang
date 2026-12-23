//! Borrows a slice for typed key access.

use core::{marker::PhantomData, ops::Index};

use crate::{IndexSpan, Key};

/// An allocation-free borrowed view of a densely keyed value table.
///
/// Copying or cloning the view preserves its backing slice without copying or cloning values.
#[derive(Debug)]
pub struct TinyMapView<'a, K: Key, V> {
    /// Contiguous values in key order.
    data: &'a [V],
    /// Restricts indexing to the declared key type.
    _key: PhantomData<K>,
}

impl<K: Key, V> Copy for TinyMapView<'_, K, V> {}

impl<K: Key, V> Clone for TinyMapView<'_, K, V> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<'a, K: Key, V> TinyMapView<'a, K, V> {
    /// Creates a view over `data`.
    ///
    /// Panics when `data` exceeds the key type's supported table length.
    pub const fn new(data: &'a [V]) -> Self {
        assert!(data.len() <= K::MAX_LEN, "dense view exceeds key domain");
        Self {
            data,
            _key: PhantomData,
        }
    }

    /// Returns the number of values in this view.
    pub const fn len(&self) -> usize {
        self.data.len()
    }

    /// Returns the densely ordered backing values without exposing raw-key conversion.
    pub const fn as_slice(&self) -> &'a [V] {
        self.data
    }

    /// Returns whether this view has no values.
    pub const fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Returns the value associated with `key`, if it is in range.
    /// The reference retains the backing slice's lifetime.
    pub fn get(&self, key: K) -> Option<&'a V> {
        self.data.get(key.index())
    }

    /// Returns the values in an owner-allocated key span.
    pub fn get_span(&self, span: IndexSpan<K>) -> Option<&'a [V]> {
        self.data.get(span.indices()?)
    }

    /// Iterates over the values in dense key order.
    /// The iterator borrows the backing slice independently of this view.
    pub fn values(&self) -> impl Iterator<Item = &'a V> {
        self.data.iter()
    }

    /// Iterates over the keys in dense key order.
    pub fn keys(&self) -> crate::Keys<K> {
        crate::Keys::from_span(0, self.len()).expect("validated dense key domain")
    }

    /// Iterates over `(key, value)` pairs in dense key order.
    /// The iterator borrows the backing slice independently of this view.
    pub fn iter(&self) -> impl Iterator<Item = (K, &'a V)> {
        self.data
            .iter()
            .enumerate()
            .map(|(index, value)| (K::from(index), value))
    }
}

impl<K: Key, V> Index<K> for TinyMapView<'_, K, V> {
    type Output = V;

    fn index(&self, key: K) -> &Self::Output {
        &self.data[key.index()]
    }
}

#[cfg(test)]
mod tests {
    use crate::{map::TinyMapView, IndexSpan, Key};
    use std::vec::Vec;

    crate::key_type!(TestKey);

    #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    struct ManualKey(usize);

    impl From<usize> for ManualKey {
        fn from(value: usize) -> Self {
            Self(value)
        }
    }

    impl Key for ManualKey {
        fn index(&self) -> usize {
            self.0
        }
    }

    static VALUES: [u16; 3] = [10, 20, 30];
    const VIEW: TinyMapView<'static, TestKey, u16> = TinyMapView::new(&VALUES);

    #[test]
    fn borrowed_view_looks_up_values_in_dense_key_order() {
        assert_eq!(VIEW.len(), 3);
        assert!(!VIEW.is_empty());
        assert_eq!(VIEW.get(TestKey::new(1)), Some(&20));
        assert_eq!(VIEW[TestKey::new(2)], 30);
        assert_eq!(VIEW.get(TestKey::new(3)), None);
        assert_eq!(
            VIEW.keys().collect::<Vec<_>>(),
            vec![TestKey::new(0), TestKey::new(1), TestKey::new(2)]
        );
        assert_eq!(
            VIEW.iter().collect::<Vec<_>>(),
            vec![
                (TestKey::new(0), &10),
                (TestKey::new(1), &20),
                (TestKey::new(2), &30),
            ]
        );
        assert_eq!(VIEW.values().collect::<Vec<_>>(), vec![&10, &20, &30]);
    }

    #[test]
    fn borrowed_view_copies_without_copying_or_cloning_values() {
        let values = [core::sync::atomic::AtomicU32::new(42)];
        let view = TinyMapView::<TestKey, _>::new(&values);
        let copies = [view, view];
        for copy in copies {
            assert!(core::ptr::eq(&copy[TestKey::new(0)], &values[0]));
        }
        assert!(core::ptr::eq(&view[TestKey::new(0)], &values[0]));
    }

    #[test]
    fn borrowed_view_exposes_exact_backing_slice() {
        let slice = VIEW.as_slice();

        assert!(core::ptr::eq(slice, &VALUES));
    }

    #[test]
    fn borrowed_references_and_iterators_outlive_view() {
        let values = [10, 20, 30];
        let (value, iter, values_iter) = {
            let view = TinyMapView::<TestKey, _>::new(&values);
            (
                view.get(TestKey::new(1)).unwrap(),
                view.iter(),
                view.values(),
            )
        };
        assert!(core::ptr::eq(value, &values[1]));
        assert_eq!(
            iter.collect::<Vec<_>>(),
            [
                (TestKey::new(0), &10),
                (TestKey::new(1), &20),
                (TestKey::new(2), &30)
            ]
        );
        assert_eq!(values_iter.collect::<Vec<_>>(), [&10, &20, &30]);
    }

    #[test]
    fn borrowed_view_resolves_an_owner_allocated_index_span() {
        assert_eq!(VIEW.get_span(IndexSpan::new(1, 2)), Some(&VALUES[1..3]));
        assert_eq!(VIEW.get_span(IndexSpan::new(2, 2)), None);
    }

    #[test]
    fn dense_keys_are_u32_backed() {
        let key = TestKey::new(42);

        assert_eq!(core::mem::size_of::<TestKey>(), 4);
        assert_eq!(key.as_u32(), 42);
        assert_eq!(TestKey::from(42_usize).as_u32(), 42);
    }

    #[test]
    fn manual_key_implementations_use_the_unbounded_default() {
        let view = TinyMapView::<ManualKey, _>::new(&VALUES);

        assert_eq!(view[ManualKey::from(1)], 20);
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    #[should_panic(expected = "dense key index exceeds u32 range")]
    fn generated_keys_reject_indices_outside_u32() {
        let _ = TestKey::from(u32::MAX as usize + 1);
    }
}
