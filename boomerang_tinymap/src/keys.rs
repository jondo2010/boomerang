//! Owning iteration over a fixed dense key domain.

use core::iter::FusedIterator;

use crate::Key;

/// An allocation-free iterator that retains keys without borrowing table values.
///
/// Obtain an iterator from a map's `keys()` method or [`crate::IndexSpan::keys`].
/// Its domain remains fixed after construction. Moving the map or mutating its values does not
/// invalidate the iterator. The caller must preserve the domain when applying keys to a table.
///
/// Forward and reverse advancement take constant time. Exhaustion retains no one-past key when the
/// final key uses the greatest supported representation.
///
/// ```
/// use boomerang_tinymap::{key_type, Keys, TinyMapRef};
/// key_type!(Row);
/// let mut keys: Keys<Row> = TinyMapRef::from_slice(&[10, 20]).keys();
/// assert_eq!(keys.next(), Some(Row::new(0)));
/// assert_eq!(keys.next_back(), Some(Row::new(1)));
/// assert_eq!(keys.next(), None);
/// ```
#[derive(Debug, PartialEq, Eq)]
pub struct Keys<K: Key> {
    /// Inclusive remaining endpoints, or no remaining keys.
    remaining: Option<(K, K)>,
}

impl<K: Key> Copy for Keys<K> {}

impl<K: Key> Clone for Keys<K> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<K: Key> Default for Keys<K> {
    fn default() -> Self {
        Self::empty()
    }
}

impl<K: Key> Keys<K> {
    /// Creates an exhausted iterator without constructing a key.
    pub const fn empty() -> Self {
        Self { remaining: None }
    }

    /// Iterates over inclusive typed endpoints from an established dense domain.
    ///
    /// Reversed endpoints produce an empty iterator. This constructor checks the key-domain
    /// limit, but it does not establish membership in a particular table.
    ///
    /// # Panics
    ///
    /// Panics when an endpoint falls outside the domain defined by [`Key::MAX_LEN`].
    pub fn inclusive(first: K, last: K) -> Self {
        assert!(
            first.index() < K::MAX_LEN && last.index() < K::MAX_LEN,
            "dense key range exceeds key domain"
        );
        Self {
            remaining: (first.index() <= last.index()).then_some((first, last)),
        }
    }

    /// Returns the inclusive endpoints that remain, or `None` after exhaustion.
    pub const fn remaining(&self) -> Option<(K, K)> {
        self.remaining
    }

    /// Returns the next key without advancing the iterator.
    pub fn peek(&self) -> Option<K> {
        self.remaining.map(|(first, _)| first)
    }

    /// Checks a start-plus-length span before converting its endpoints to keys.
    pub(crate) fn from_span(start: usize, len: usize) -> Option<Self> {
        let end = start.checked_add(len)?;
        if end > K::MAX_LEN {
            return None;
        }
        Some(if len == 0 {
            Self::empty()
        } else {
            Self {
                remaining: Some((K::from(start), K::from(end - 1))),
            }
        })
    }
}

impl<K: Key> Iterator for Keys<K> {
    type Item = K;

    #[inline]
    fn next(&mut self) -> Option<K> {
        let (first, last) = self.remaining?;
        self.remaining = if first.index() == last.index() {
            None
        } else {
            Some((K::from(first.index() + 1), last))
        };
        Some(first)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let len = self.len();
        (len, Some(len))
    }

    fn last(mut self) -> Option<K> {
        self.next_back()
    }

    fn count(self) -> usize {
        self.len()
    }
}

impl<K: Key> DoubleEndedIterator for Keys<K> {
    #[inline]
    fn next_back(&mut self) -> Option<K> {
        let (first, last) = self.remaining?;
        self.remaining = if first.index() == last.index() {
            None
        } else {
            Some((first, K::from(last.index() - 1)))
        };
        Some(last)
    }
}

impl<K: Key> ExactSizeIterator for Keys<K> {
    fn len(&self) -> usize {
        self.remaining
            .map_or(0, |(first, last)| last.index() - first.index() + 1)
    }
}

impl<K: Key> FusedIterator for Keys<K> {}
