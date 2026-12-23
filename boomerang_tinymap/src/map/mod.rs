//! A map that uses a custom key type to index its values.
//!
//! [`TinyMap`] is a map that uses a custom key type to index its values. It is more efficient than a
//! `std::collections::HashMap` or `std::collections::BTreeMap` as the keys are known at compile time and are small
//! integers.
//!
//! Key values are not created by the user, but are instead created by the `TinyMap` itself when
//! inserting values.
//!
//! # Examples
//!
//! ```
//! use boomerang_tinymap::{DefaultKey, TinyMap};
//!
//! let mut map = TinyMap::<DefaultKey, i32>::new();
//! let key1 = map.insert(10);
//! let key2 = map.insert(20);
//!
//! assert_eq!(map[key1], 10);
//! assert_eq!(map[key2], 20);
//! ```
use alloc::{format, vec::Vec};
use core::{
    fmt::{Debug, Display},
    iter::Enumerate,
    marker::PhantomData,
    ops::{Index, IndexMut},
};

use crate::{IndexSpan, Key};

mod chunks;
mod iter_many;
mod view;

pub use chunks::{Chunks, ChunksMut, SplitChunks};
use chunks::{PtrChunksMut, SplitPtrChunks};
pub use iter_many::IterManyMut;
pub use view::TinyMapView;

/// A dense collection cannot represent the requested number of values.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CapacityError {
    /// Greatest value count representable by the map's key type.
    max_len: usize,
    /// Value count requested by the failed operation.
    attempted_len: usize,
}

impl CapacityError {
    /// Records the key-domain limit and the value count that exceeded it.
    const fn new(max_len: usize, attempted_len: usize) -> Self {
        Self {
            max_len,
            attempted_len,
        }
    }

    /// Returns the greatest representable collection length.
    pub const fn max_len(self) -> usize {
        self.max_len
    }

    /// Returns the length requested by the failed operation.
    pub const fn attempted_len(self) -> usize {
        self.attempted_len
    }
}

impl Display for CapacityError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            formatter,
            "dense collection length {} exceeds key capacity {}",
            self.attempted_len, self.max_len
        )
    }
}

#[cfg(feature = "std")]
impl std::error::Error for CapacityError {}

/// A map that uses a custom key type to index its values.
///
/// See the [module-level documentation](index.html) for more information.
#[derive(Clone, Eq, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct TinyMap<K: Key, V> {
    /// Contiguous values in key order.
    pub(crate) data: Vec<V>,
    /// Restricts indexing to the declared key type.
    #[cfg_attr(feature = "serde", serde(skip))]
    _k: PhantomData<K>,
}

impl<K: Key + Debug, V: Debug> Debug for TinyMap<K, V> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_map().entries(self.iter()).finish()
    }
}

impl<K: Key + Display, V: Display> Display for TinyMap<K, V> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let ty = core::any::type_name::<Self>();
        let vals = self
            .values()
            .map(|v| format!("{v}"))
            .collect::<Vec<_>>()
            .join(", ");
        write!(f, "[{vals}].into_iter().collect::<{ty}>()")
    }
}

impl<K: Key, V> Default for TinyMap<K, V> {
    fn default() -> Self {
        Self {
            data: Vec::new(),
            _k: PhantomData,
        }
    }
}

#[derive(Debug)]
pub struct Iter<'a, K: Key, V> {
    /// Pairs each shared value with its index.
    inner: Enumerate<core::slice::Iter<'a, V>>,
    /// Specifies the key type for the returned indices.
    _k: PhantomData<K>,
}

#[derive(Debug)]
pub struct IntoIter<K: Key, V> {
    /// Pairs each owned value with its index.
    inner: Enumerate<alloc::vec::IntoIter<V>>,
    /// Specifies the key type for the returned indices.
    _k: PhantomData<K>,
}

impl<'a, K: Key, V> Iterator for Iter<'a, K, V> {
    type Item = (K, &'a V);

    fn next(&mut self) -> Option<Self::Item> {
        self.inner
            .next()
            .map(|(index, value)| (K::from(index), value))
    }
}

impl<K: Key, V> Iterator for IntoIter<K, V> {
    type Item = (K, V);

    fn next(&mut self) -> Option<Self::Item> {
        self.inner
            .next()
            .map(|(index, value)| (K::from(index), value))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }
}

impl<K: Key, V> Index<K> for TinyMap<K, V> {
    type Output = V;

    fn index(&self, key: K) -> &Self::Output {
        &self.data[key.index()]
    }
}

impl<K: Key, V> IndexMut<K> for TinyMap<K, V> {
    fn index_mut(&mut self, key: K) -> &mut Self::Output {
        &mut self.data[key.index()]
    }
}

impl<K: Key, V> TinyMap<K, V> {
    /// Creates an empty `TinyMap`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates an emtpy `TinyMap` with the given capacity.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            data: Vec::with_capacity(capacity),
            _k: PhantomData,
        }
    }

    /// Inserts a new value into the map and returns the key.
    pub fn insert(&mut self, value: V) -> K {
        self.try_insert(value)
            .unwrap_or_else(|error| panic!("{error}"))
    }

    /// Inserts a new value and returns its owner-generated key.
    ///
    /// Returns an error without modifying the map when the key domain is full.
    pub fn try_insert(&mut self, value: V) -> Result<K, CapacityError> {
        self.try_insert_with_key(|_| value)
    }

    /// Inserts a value created from its owner-generated key.
    pub fn insert_with_key<F>(&mut self, f: F) -> K
    where
        F: FnOnce(K) -> V,
    {
        self.try_insert_with_key(f)
            .unwrap_or_else(|error| panic!("{error}"))
    }

    /// Inserts a value created from its owner-generated key.
    ///
    /// The factory is not called when the key domain is full.
    pub fn try_insert_with_key<F>(&mut self, f: F) -> Result<K, CapacityError>
    where
        F: FnOnce(K) -> V,
    {
        let attempted_len = self.data.len().saturating_add(1);
        if attempted_len > K::MAX_LEN {
            return Err(CapacityError::new(K::MAX_LEN, attempted_len));
        }
        let key = K::from(self.data.len());
        self.data.push(f(key));
        Ok(key)
    }

    /// Appends an exact-size value segment and returns its generated key span.
    ///
    /// Capacity is checked before the map is modified.
    pub fn try_extend_exact<I>(&mut self, values: I) -> Result<IndexSpan<K>, CapacityError>
    where
        I: IntoIterator<Item = V>,
        I::IntoIter: ExactSizeIterator,
    {
        let values = values.into_iter();
        let start = self.data.len();
        let additional = values.len();
        let attempted_len = start.saturating_add(additional);
        if start.checked_add(additional).is_none() || attempted_len > K::MAX_LEN {
            return Err(CapacityError::new(K::MAX_LEN, attempted_len));
        }
        self.data.extend(values);
        Ok(IndexSpan::new(start, additional))
    }

    /// Appends an exact-size segment built from each owner-generated key.
    ///
    /// Capacity is checked before the factory is called or the map is modified.
    pub fn try_extend_exact_with_key<I, F>(
        &mut self,
        items: I,
        mut f: F,
    ) -> Result<IndexSpan<K>, CapacityError>
    where
        I: IntoIterator,
        I::IntoIter: ExactSizeIterator,
        F: FnMut(K, I::Item) -> V,
    {
        let items = items.into_iter();
        let start = self.data.len();
        let additional = items.len();
        let attempted_len = start.saturating_add(additional);
        if start.checked_add(additional).is_none() || attempted_len > K::MAX_LEN {
            return Err(CapacityError::new(K::MAX_LEN, attempted_len));
        }
        self.data.extend(
            items
                .enumerate()
                .map(|(offset, item)| f(K::from(start + offset), item)),
        );
        Ok(IndexSpan::new(start, additional))
    }

    /// Collects values into a dense map while enforcing the key capacity.
    pub fn try_from_iter<I>(values: I) -> Result<Self, CapacityError>
    where
        I: IntoIterator<Item = V>,
    {
        let values = values.into_iter();
        let mut map = Self::with_capacity(values.size_hint().0.min(K::MAX_LEN));
        for value in values {
            map.try_insert(value)?;
        }
        Ok(map)
    }

    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    pub fn keys(&self) -> impl Iterator<Item = K> {
        (0..self.data.len()).map(K::from)
    }

    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.data.iter()
    }

    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut V> {
        self.data.iter_mut()
    }

    /// Returns an iterator over the (`K`, `V`) entries in the map.
    pub fn iter(&self) -> Iter<'_, K, V> {
        Iter {
            inner: self.data.iter().enumerate(),
            _k: PhantomData,
        }
    }

    /// Returns a reference to the value corresponding to the key.
    pub fn get(&self, key: K) -> Option<&V> {
        self.data.get(key.index())
    }

    /// Returns the values in an owner-allocated key span.
    pub fn get_span(&self, span: IndexSpan<K>) -> Option<&[V]> {
        self.data.get(span.indices()?)
    }

    /// Borrows this map as an allocation-free typed view.
    pub fn as_view(&self) -> TinyMapView<'_, K, V> {
        TinyMapView::new(&self.data)
    }

    /// Borrows selected values in key order.
    ///
    /// # Safety
    ///
    /// Each key must select a distinct occupied slot.
    pub unsafe fn iter_many_unchecked_mut<'a, I>(
        &'a mut self,
        keys: I,
    ) -> IterManyMut<'a, K, V, I::IntoIter>
    where
        I: IntoIterator<Item = K>,
        <I as IntoIterator>::IntoIter: 'a,
    {
        IterManyMut::new(self.data.as_mut_ptr(), keys.into_iter())
    }

    /// Returns a pointer to each selected value in key order.
    ///
    /// # Safety
    ///
    /// Each key must index the map. Respect shared access when you use the pointers.
    pub unsafe fn iter_many_unchecked_ptrs<'a, I>(
        &'a self,
        keys: I,
    ) -> impl Iterator<Item = *const V> + 'a
    where
        I: IntoIterator<Item = K>,
        <I as IntoIterator>::IntoIter: 'a,
    {
        keys.into_iter()
            .map(move |key| self.data.as_ptr().wrapping_add(key.index()))
    }

    /// Returns a mutable pointer to each selected value in key order.
    ///
    /// # Safety
    ///
    /// Each key must index the map. Preserve exclusive access when you use the pointers.
    pub unsafe fn iter_many_unchecked_ptrs_mut<'a, I>(
        &'a mut self,
        keys: I,
    ) -> impl Iterator<Item = *mut V> + 'a
    where
        I: IntoIterator<Item = K>,
        <I as IntoIterator>::IntoIter: 'a,
    {
        keys.into_iter()
            .map(|key| self.data.as_mut_ptr().wrapping_add(key.index()))
    }

    /// Borrows shared and mutable values in two separate key orders.
    ///
    /// # Safety
    ///
    /// All keys must index the map. Each mutable key must occur only once across both inputs.
    pub fn iter_many_unchecked_split<'a, I, IM>(
        &'a mut self,
        keys: I,
        keys_mut: IM,
    ) -> (
        impl Iterator<Item = &'a V> + 'a,
        impl Iterator<Item = &'a mut V> + 'a,
    )
    where
        I: IntoIterator<Item = K>,
        <I as IntoIterator>::IntoIter: 'a,
        IM: IntoIterator<Item = K>,
        <IM as IntoIterator>::IntoIter: 'a,
    {
        let ptr = self.data.as_mut_ptr();
        let iter = keys
            .into_iter()
            .map(move |key| unsafe { ptr.add(key.index()).as_ref().unwrap() });

        let iter_mut = IterManyMut::new(ptr, keys_mut.into_iter());

        (iter, iter_mut)
    }

    /// Groups shared and mutable references by the supplied key sequences.
    ///
    /// # Safety
    ///
    /// All keys must index the map. Each mutable key must occur only once across all groups.
    pub unsafe fn iter_chunks_split_unchecked<IO1, IO2, II>(
        &mut self,
        keys: IO1,
        keys_mut: IO2,
    ) -> SplitChunks<'_, K, V, IO1, IO2, II>
    where
        IO1: Iterator<Item = II> + ExactSizeIterator + Send,
        IO2: Iterator<Item = II> + ExactSizeIterator + Send,
        II: Iterator<Item = K> + ExactSizeIterator + Send,
    {
        (
            Chunks {
                ptr: self.data.as_ptr(),
                keys,
                _marker: PhantomData,
            },
            ChunksMut {
                ptr: self.data.as_mut_ptr(),
                keys: keys_mut,
                _marker: PhantomData,
            },
        )
    }

    /// Groups mutable pointers by the two supplied sequences of key groups.
    ///
    /// # Safety
    ///
    /// Use distinct valid keys across both inputs. Preserve exclusive access through the pointers.
    pub unsafe fn iter_ptr_chunks_split_unchecked<IO1, IO2, II>(
        &mut self,
        keys: IO1,
        keys_mut: IO2,
    ) -> SplitPtrChunks<'_, K, V, IO1, IO2, II>
    where
        IO1: Iterator<Item = II>,
        IO2: Iterator<Item = II>,
        II: Iterator<Item = K>,
    {
        (
            PtrChunksMut(ChunksMut {
                ptr: self.data.as_mut_ptr(),
                keys,
                _marker: PhantomData,
            }),
            PtrChunksMut(ChunksMut {
                ptr: self.data.as_mut_ptr(),
                keys: keys_mut,
                _marker: PhantomData,
            }),
        )
    }
}

impl<K: Key, V> FromIterator<V> for TinyMap<K, V> {
    fn from_iter<T: IntoIterator<Item = V>>(iter: T) -> Self {
        Self::try_from_iter(iter).unwrap_or_else(|error| panic!("{error}"))
    }
}

impl<K: Key, V> IntoIterator for TinyMap<K, V> {
    type Item = (K, V);
    type IntoIter = IntoIter<K, V>;

    fn into_iter(self) -> Self::IntoIter {
        IntoIter {
            inner: self.data.into_iter().enumerate(),
            _k: PhantomData,
        }
    }
}

#[cfg(test)]
mod tests;
