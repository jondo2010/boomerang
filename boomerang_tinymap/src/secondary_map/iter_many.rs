//! Borrows several occupied slots by key.

use super::*;

use core::marker::PhantomData;

pub struct IterManyMut<'a, K: Key, V, I>
where
    I: Iterator<Item = K>,
{
    /// Base address for unchecked key offsets.
    ptr: *mut Option<V>,
    /// Remaining indices in the requested order.
    keys: I,
    /// Preserves the exclusive map borrow throughout iteration.
    _marker: PhantomData<&'a mut V>,
}

impl<K: Key, V, I> IterManyMut<'_, K, V, I>
where
    I: Iterator<Item = K>,
{
    /// Starts an exclusive traversal with distinct keys for occupied slots.
    pub(crate) fn new(ptr: *mut Option<V>, keys: I) -> Self {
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
            let ptr = self.ptr.add(key.index());
            (*ptr).as_mut().unwrap()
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DefaultKey;

    #[test]
    fn test_iter_many_unchecked_mut() {
        let mut map = TinySecondaryMap::<DefaultKey, _>::with_capacity(10);
        map.insert(DefaultKey(3), 4);
        map.insert(DefaultKey(0), 1);
        map.insert(DefaultKey(2), 3);
        map.insert(DefaultKey(1), 2);

        let keys = [DefaultKey(0), DefaultKey(2), DefaultKey(3)];
        let mut values = unsafe { map.iter_many_unchecked_mut(keys.iter().copied()) };
        assert_eq!(values.len(), 3);
        assert_eq!(values.next(), Some(&mut 1));
        assert_eq!(values.next(), Some(&mut 3));
        assert_eq!(values.next(), Some(&mut 4));
    }
}
