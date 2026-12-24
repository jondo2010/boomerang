//! Visits selected values in the supplied key order.

use core::marker::PhantomData;

use super::Key;

/// Borrows values in the requested key order.
pub struct IterMany<'a, K: Key, V, I>
where
    I: Iterator<Item = K>,
{
    /// Base address for unchecked key offsets.
    ptr: *const V,
    /// Remaining indices in the requested order.
    keys: I,
    /// Limits shared access to the map borrow.
    _marker: PhantomData<&'a V>,
}

impl<K: Key, V, I> IterMany<'_, K, V, I>
where
    I: Iterator<Item = K>,
{
    /// Starts a shared traversal with keys that index the supplied buffer.
    pub(crate) fn new(ptr: *const V, keys: I) -> Self {
        Self {
            ptr,
            keys,
            _marker: PhantomData,
        }
    }
}

impl<'a, K: Key, V, I> Iterator for IterMany<'a, K, V, I>
where
    I: Iterator<Item = K>,
{
    type Item = &'a V;

    fn next(&mut self) -> Option<Self::Item> {
        self.keys.next().map(|key| unsafe {
            let ptr = self.ptr.wrapping_add(key.index());
            &*ptr
        })
    }
}

impl<K: Key, V, I> ExactSizeIterator for IterMany<'_, K, V, I>
where
    I: Iterator<Item = K> + ExactSizeIterator,
{
    fn len(&self) -> usize {
        self.keys.len()
    }
}

unsafe impl<K: Key, V: Send, I: Iterator<Item = K>> Send for IterMany<'_, K, V, I> {}

/// Yields constant pointers in the requested key order.
#[allow(dead_code)]
pub struct IterManyPtr<'a, K: Key, V, I>(pub IterMany<'a, K, V, I>)
where
    I: Iterator<Item = K>;

impl<K: Key, V, I> Iterator for IterManyPtr<'_, K, V, I>
where
    I: Iterator<Item = K>,
{
    type Item = *const V;

    fn next(&mut self) -> Option<Self::Item> {
        self.0
            .keys
            .next()
            .map(|key| self.0.ptr.wrapping_add(key.index()))
    }
}

pub struct IterManyMut<'a, K: Key, V, I>
where
    I: Iterator<Item = K>,
{
    /// Base address for unchecked key offsets.
    ptr: *mut V,
    /// Remaining indices in the requested order.
    keys: I,
    /// Preserves the exclusive map borrow throughout iteration.
    _marker: PhantomData<&'a mut V>,
}

impl<K: Key, V, I> IterManyMut<'_, K, V, I>
where
    I: Iterator<Item = K>,
{
    /// Starts an exclusive traversal with distinct keys that index the supplied buffer.
    pub(crate) fn new(ptr: *mut V, keys: I) -> Self {
        Self {
            ptr,
            keys,
            _marker: PhantomData,
        }
    }
}

impl<'a, K: Key, V, I> Iterator for IterManyMut<'a, K, V, I>
where
    I: Iterator<Item = K>,
{
    type Item = &'a mut V;

    fn next(&mut self) -> Option<Self::Item> {
        self.keys.next().map(|key| unsafe {
            let ptr = self.ptr.wrapping_add(key.index());
            &mut *ptr
        })
    }
}

impl<K: Key, V, I> ExactSizeIterator for IterManyMut<'_, K, V, I>
where
    I: Iterator<Item = K> + ExactSizeIterator,
{
    fn len(&self) -> usize {
        self.keys.len()
    }
}

unsafe impl<K: Key, V: Send, I: Iterator<Item = K>> Send for IterManyMut<'_, K, V, I> {}

/// Yields mutable pointers in the requested key order.
pub struct IterManyPtrMut<'a, K: Key, V, I>(pub IterManyMut<'a, K, V, I>)
where
    I: Iterator<Item = K>;

impl<K: Key, V, I> Iterator for IterManyPtrMut<'_, K, V, I>
where
    I: Iterator<Item = K>,
{
    type Item = *mut V;

    fn next(&mut self) -> Option<Self::Item> {
        self.0
            .keys
            .next()
            .map(|key| self.0.ptr.wrapping_add(key.index()))
    }
}

#[cfg(test)]
mod tests {
    use crate::DefaultKey;
    use std::vec::Vec;

    use crate::TinyMap;

    #[test]
    fn test_get_many_unchecked_mut() {
        let mut map = TinyMap::<DefaultKey, usize>::new();
        let _k1 = map.insert(0);
        let k2 = map.insert(1);
        let k3 = map.insert(2);
        let k4 = map.insert(3);
        let k5 = map.insert(4);
        let k6 = map.insert(5);

        let values = unsafe {
            map.iter_many_unchecked_mut([k4, k2, k6, k3, k5]).map(|x| {
                *x += 1;
                *x
            })
        };

        assert_eq!(values.collect::<Vec<_>>(), vec![4, 2, 6, 3, 5]);
    }

    #[test]
    fn test_get_many_unchecked_mut_send() {
        let mut map = TinyMap::<DefaultKey, usize>::new();
        let k1 = map.insert(0);
        let _k2 = map.insert(1);
        let k3 = map.insert(2);
        let _k4 = map.insert(3);
        let k5 = map.insert(4);
        let _k6 = map.insert(5);
        let keys = [k1, k3, k5];

        let map = std::thread::scope(|scope| {
            let thread = scope.spawn(move || {
                for v in unsafe { map.iter_many_unchecked_mut(keys) } {
                    *v += 1;
                }
                map
            });

            thread.join().unwrap()
        });

        assert_eq!(
            map.values().copied().collect::<Vec<_>>(),
            vec![1, 1, 3, 3, 5, 5]
        );
    }

    #[test]
    fn test_iter_many_unchecked_split() {
        let mut map = TinyMap::<DefaultKey, usize>::with_capacity(5);
        let k1 = map.insert(1);
        let k2 = map.insert(2);
        let k3 = map.insert(3);
        let k4 = map.insert(4);
        let k5 = map.insert(5);

        let (values, values_mut) = map.iter_many_unchecked_split([k3, k1, k5], [k2, k4]);
        assert_eq!(values.collect::<Vec<_>>(), vec![&3, &1, &5]);
        assert_eq!(values_mut.collect::<Vec<_>>(), vec![&mut 2, &mut 4]);

        let (_, values_mut) = map.iter_many_unchecked_split([], [k2, k4]);
        for v in values_mut {
            *v += 1;
        }
        assert_eq!(map.values().collect::<Vec<_>>(), vec![&1, &3, &3, &5, &5]);
    }

    #[test]
    fn test_iter_many_unchecked_ptrs() {
        let mut map = TinyMap::<DefaultKey, usize>::new();
        let k1 = map.insert(10);
        let k2 = map.insert(20);
        let k3 = map.insert(30);
        let k4 = map.insert(40);

        // Collect the raw pointers
        let ptrs = unsafe {
            map.iter_many_unchecked_ptrs([k3, k1, k4, k2])
                .collect::<Vec<_>>()
        };

        // Verify pointer values by dereferencing them
        let values: Vec<usize> = unsafe { ptrs.iter().map(|&ptr| *ptr).collect() };

        assert_eq!(values, vec![30, 10, 40, 20]);
    }
}
