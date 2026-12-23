//! Fixed-shape sequence construction over supported storage adapters.
//!
//! A [`TinyVecBuilder`] initializes values in inline, caller-provided, or heap storage. Seal the
//! builder after construction, move the resulting [`SealedTinyVec`] into its final owner, and then
//! expose [`TinyVecRef`] or [`TinyVecMut`] during execution. Borrowed views contain no backing type;
//! mutable views may change values but never the initialized length.
//!
//! The storage trait is private because it owns the unsafe initialized-prefix and destruction
//! invariants. Downstream users choose the public [`InlineStorage`] or [`BorrowedStorage`] adapters,
//! or use the `alloc`-gated heap constructor, rather than implementing that trait.

pub(crate) mod storage;

use core::{marker::PhantomData, mem::ManuallyDrop};

use crate::TinyMapError;

#[cfg(feature = "alloc")]
pub use storage::HeapStorage;
use storage::Storage;
pub use storage::{BorrowedStorage, InlineStorage};

/// A not-yet-sealed sequence builder.
///
/// Values occupy the initialized prefix of its private backing storage. The
/// storage interface remains private so callers cannot observe or alter the
/// initialized-slot metadata. Inline and borrowed storage have fixed capacity;
/// heap storage may grow and allocate while values are appended.
#[allow(private_bounds)]
pub struct TinyVecBuilder<T, B: Storage<T>> {
    /// Storage for the initialized prefix and any spare slots.
    backing: B,
    /// Length of the initialized prefix.
    initialized: usize,
    /// Tracks ownership of elements stored through the backing type.
    marker: PhantomData<T>,
}

/// A fixed-shape sequence whose initialized values are ready for later phases.
///
/// A sealed sequence can move freely. It deliberately offers only borrowed
/// value views, not structural mutation.
#[allow(private_bounds)]
pub struct SealedTinyVec<T, B: Storage<T>> {
    /// Storage for the initialized prefix and any spare slots.
    backing: B,
    /// Length of the initialized prefix.
    initialized: usize,
    /// Tracks ownership of elements stored through the backing type.
    marker: PhantomData<T>,
}

/// A borrowed read-only view of the initialized values in a sealed TinyVec.
pub struct TinyVecRef<'a, T> {
    /// Shared slice of initialized elements.
    values: &'a [T],
}

impl<T> Clone for TinyVecRef<'_, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for TinyVecRef<'_, T> {}

/// A borrowed value-mutation view of a sealed TinyVec.
///
/// It cannot append, remove, or otherwise change the sequence length.
pub struct TinyVecMut<'a, T> {
    /// Exclusive slice of initialized elements.
    values: &'a mut [T],
}

#[allow(private_bounds)]
impl<T, B: Storage<T>> TinyVecBuilder<T, B> {
    /// Returns the greatest number of values this backing can hold.
    pub fn capacity(&self) -> usize {
        self.backing.capacity()
    }

    /// Returns the number of values currently initialized in the builder.
    pub const fn len(&self) -> usize {
        self.initialized
    }

    /// Returns whether the builder contains no initialized values.
    pub const fn is_empty(&self) -> bool {
        self.initialized == 0
    }

    /// Borrows the initialized prefix without spare slots.
    pub(crate) fn as_slice(&self) -> &[T] {
        self.backing.values(self.initialized)
    }

    /// Borrows the initialized prefix for in-place updates.
    pub(crate) fn as_mut_slice(&mut self) -> &mut [T] {
        self.backing.values_mut(self.initialized)
    }

    /// Transfers initialized values into a move-safe, fixed-shape sequence.
    pub fn seal(self) -> SealedTinyVec<T, B> {
        let builder = ManuallyDrop::new(self);
        // SAFETY: ManuallyDrop prevents TinyVecBuilder::drop from observing or
        // dropping this backing after ownership is transferred. ptr::read moves
        // the backing exactly once into SealedTinyVec; the initialized prefix
        // is unchanged, so its value-ownership metadata transfers intact.
        unsafe {
            SealedTinyVec {
                backing: core::ptr::read(&builder.backing),
                initialized: builder.initialized,
                marker: PhantomData,
            }
        }
    }

    /// Appends one value.
    ///
    /// Inline and borrowed storage append without allocating. Heap storage may
    /// grow its backing vector and allocate.
    pub fn try_push(&mut self, value: T) -> Result<(), TinyMapError> {
        let limit = self.backing.capacity();
        if self.initialized == limit {
            return Err(TinyMapError::Capacity {
                limit,
                requested: self.initialized.saturating_add(1),
            });
        }

        self.backing.write_slot(self.initialized, value);
        self.initialized += 1;
        Ok(())
    }

    /// Extends from an iterator that promises an exact length.
    ///
    /// The advertised length is checked before consuming the iterator. Any
    /// iterator length lie, returned error, or unwind restores the builder to
    /// its original initialized prefix.
    pub fn try_extend_exact<I>(&mut self, mut values: I) -> Result<(), TinyMapError>
    where
        I: ExactSizeIterator<Item = T>,
    {
        let expected = values.len();
        let limit = self.backing.capacity();
        if expected > limit.saturating_sub(self.initialized) {
            return Err(TinyMapError::Capacity {
                limit,
                requested: self.initialized.saturating_add(expected),
            });
        }

        let rollback = Rollback::new(self);
        for actual in 0..expected {
            let Some(value) = values.next() else {
                return Err(TinyMapError::ExactLength { expected, actual });
            };
            rollback.builder.try_push(value)?;
        }

        let mut actual = expected;
        for extra in values.by_ref() {
            actual = actual.saturating_add(1);
            drop(extra);
        }
        if actual != expected {
            return Err(TinyMapError::ExactLength { expected, actual });
        }

        drop(values);
        rollback.commit();
        Ok(())
    }

    /// Drops values added after the saved length.
    fn drop_suffix_from(&mut self, original: usize) {
        drop_initialized::<T, _>(&mut self.backing, &mut self.initialized, original);
    }
}

impl<T, const N: usize> TinyVecBuilder<T, InlineStorage<T, N>> {
    /// Creates a builder backed by exactly `N` inline slots.
    pub fn inline() -> Self {
        new_builder(InlineStorage::new())
    }
}

impl<'a, T> TinyVecBuilder<T, BorrowedStorage<'a, T>> {
    /// Creates a builder backed by caller-provided slots.
    pub fn borrowed(backing: BorrowedStorage<'a, T>) -> Self {
        new_builder(backing)
    }
}

#[cfg(feature = "alloc")]
impl<T> TinyVecBuilder<T, HeapStorage<T>> {
    /// Creates an empty heap-backed builder.
    pub fn heap() -> Self {
        new_builder(HeapStorage::new())
    }
}

impl<T, B: Storage<T>> Drop for TinyVecBuilder<T, B> {
    fn drop(&mut self) {
        drop_initialized::<T, _>(&mut self.backing, &mut self.initialized, 0);
    }
}

#[allow(private_bounds)]
impl<T, B: Storage<T>> SealedTinyVec<T, B> {
    /// Returns the number of fixed-shape values in this sealed sequence.
    pub const fn len(&self) -> usize {
        self.initialized
    }

    /// Returns whether the sealed sequence has no values.
    pub const fn is_empty(&self) -> bool {
        self.initialized == 0
    }

    /// Returns a read-only borrowed view of the initialized values.
    pub fn as_ref(&self) -> TinyVecRef<'_, T> {
        TinyVecRef {
            values: self.backing.values(self.initialized),
        }
    }

    /// Returns a borrowed view that may update values but not sequence shape.
    pub fn as_mut(&mut self) -> TinyVecMut<'_, T> {
        TinyVecMut {
            values: self.backing.values_mut(self.initialized),
        }
    }
}

impl<T, B: Storage<T>> Drop for SealedTinyVec<T, B> {
    fn drop(&mut self) {
        drop_initialized::<T, _>(&mut self.backing, &mut self.initialized, 0);
    }
}

#[cfg(feature = "alloc")]
impl<T> SealedTinyVec<T, HeapStorage<T>> {
    /// Transfers the heap allocation to the caller.
    pub(crate) fn into_vec(self) -> alloc::vec::Vec<T> {
        let sealed = ManuallyDrop::new(self);
        // SAFETY: ManuallyDrop suppresses SealedTinyVec::drop. The backing is
        // read exactly once, taking ownership of every initialized value; its
        // Vec length equals the initialized prefix maintained by the builder.
        unsafe { core::ptr::read(&sealed.backing).into_vec() }
    }
}

impl<'a, T> TinyVecRef<'a, T> {
    /// Borrows all elements of an initialized slice.
    pub(crate) const fn from_slice(values: &'a [T]) -> Self {
        Self { values }
    }

    /// Returns the exact initialized backing slice.
    pub const fn as_slice(&self) -> &'a [T] {
        self.values
    }

    /// Returns the number of values in this view.
    pub const fn len(&self) -> usize {
        self.values.len()
    }

    /// Returns whether the view has no values.
    pub const fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// Iterates over the borrowed values.
    pub fn iter(&self) -> core::slice::Iter<'a, T> {
        self.values.iter()
    }
}

impl<'a, T> TinyVecMut<'a, T> {
    /// Borrows an initialized slice for in-place value updates.
    pub const fn from_slice(values: &'a mut [T]) -> Self {
        Self { values }
    }

    /// Returns the exact initialized backing slice.
    pub fn as_slice(&self) -> &[T] {
        self.values
    }

    /// Returns the exact initialized backing slice for value mutation.
    pub fn as_mut_slice(&mut self) -> &mut [T] {
        self.values
    }

    /// Returns the number of values in this view.
    pub const fn len(&self) -> usize {
        self.values.len()
    }

    /// Returns whether the view has no values.
    pub const fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// Iterates over the borrowed values.
    pub fn iter(&self) -> core::slice::Iter<'_, T> {
        self.values.iter()
    }

    /// Iterates mutably over the borrowed values without changing their count.
    pub fn iter_mut(&mut self) -> core::slice::IterMut<'_, T> {
        self.values.iter_mut()
    }
}

/// Starts an empty builder on the supplied storage.
fn new_builder<T, B: Storage<T>>(backing: B) -> TinyVecBuilder<T, B> {
    TinyVecBuilder {
        backing,
        initialized: 0,
        marker: PhantomData,
    }
}

/// Drops the suffix with a guard for destructor panics.
fn drop_initialized<T, B: Storage<T>>(backing: &mut B, initialized: &mut usize, original: usize) {
    let mut cleanup = DropRemaining {
        backing,
        initialized,
        original,
        marker: PhantomData,
        active: true,
    };
    cleanup.run();
    cleanup.active = false;
}

/// Cleans a remaining initialized suffix, including while a value destructor unwinds.
///
/// Each slot is protected by a nested guard. If one value destructor panics,
/// that guard cleans the remaining valid slots during the active unwind. A
/// second destructor panic is intentionally left to Rust's normal double-panic
/// abort behavior.
struct DropRemaining<'a, T, B: Storage<T>> {
    /// Storage that owns the remaining values.
    backing: &'a mut B,
    /// Live prefix length shared with nested cleanup guards.
    initialized: &'a mut usize,
    /// Length of the prefix to retain.
    original: usize,
    /// Tracks ownership of elements stored through the backing type.
    marker: PhantomData<T>,
    /// Enables cleanup on drop until the guarded operation succeeds.
    active: bool,
}

impl<T, B: Storage<T>> DropRemaining<'_, T, B> {
    /// Shortens the prefix before each destructor call to prevent a second drop.
    fn run(&mut self) {
        while *self.initialized > self.original {
            *self.initialized -= 1;
            let index = *self.initialized;
            let mut remaining = DropRemaining {
                backing: &mut *self.backing,
                initialized: &mut *self.initialized,
                original: self.original,
                marker: PhantomData,
                active: true,
            };
            remaining.backing.drop_slot(index);
            remaining.active = false;
        }
    }
}

impl<T, B: Storage<T>> Drop for DropRemaining<'_, T, B> {
    fn drop(&mut self) {
        if self.active {
            self.run();
        }
    }
}

/// Restores the original length if an extension fails or unwinds.
struct Rollback<'a, T, B: Storage<T>> {
    /// Exclusive access to the vector under construction.
    builder: &'a mut TinyVecBuilder<T, B>,
    /// Length of the prefix to retain.
    original: usize,
    /// Disables rollback after a successful extension.
    committed: bool,
}

impl<'a, T, B: Storage<T>> Rollback<'a, T, B> {
    /// Saves the current length before the first write.
    fn new(builder: &'a mut TinyVecBuilder<T, B>) -> Self {
        Self {
            original: builder.initialized,
            builder,
            committed: false,
        }
    }

    /// Keeps the new values when the guard drops.
    fn commit(mut self) {
        self.committed = true;
    }
}

impl<T, B: Storage<T>> Drop for Rollback<'_, T, B> {
    fn drop(&mut self) {
        if !self.committed {
            self.builder.drop_suffix_from(self.original);
        }
    }
}

#[cfg(test)]
mod tests;
