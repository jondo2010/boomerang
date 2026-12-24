//! Fixed-capacity indices over one Enclave's admission records.
//!
//! The free list contains only reusable, unoccupied slots. Allocation and cancellation take O(1) time.
//! Three min-heaps order records by `(Tag, AdmissionSlot)`:
//!
//! - Tagged contains staged values, worker claims, and accepted payload handles.
//! - Staged contains typed values available for worker transfer.
//! - Accepted contains payload handles available for machine transfer.
//!
//! A claim leaves its tagged obligation in place until canonical transfer or explicit retirement.
//! Restoration returns the same slot to staged selection without changing its tagged obligation.
//! Earliest queries take O(1) time. Membership changes take O(log N) time without allocation.
//! Each record retains its heap positions for removal without searching.
//! Positions use storage offsets; stored record identities remain typed `AdmissionSlot` keys.
use super::{AcceptedState, AdmissionEntry};
use crate::{storage::AdmissionSlot, time::Tag};
use tinymap::TinyMapMut;

/// Heap key that orders equal tags by admission slot.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Entry {
    /// Logical time assigned to the input.
    tag: Tag,
    /// Record identity and tie breaker.
    slot: AdmissionSlot,
}

/// Selects which admission states belong to a heap.
#[derive(Clone, Copy)]
enum Kind {
    /// All outstanding inputs with assigned tags, including worker claims.
    Tagged,
    /// Typed values available to workers.
    Staged,
    /// Payload handles available to the machine.
    Accepted,
}
impl Kind {
    /// Returns the offset for this heap in each record's position table.
    fn position(self) -> usize {
        match self {
            Self::Tagged => 0,
            Self::Staged => 1,
            Self::Accepted => 2,
        }
    }
    /// Returns the assigned tag only if this heap includes the state.
    fn tag(self, state: Option<&AcceptedState>) -> Option<Tag> {
        match (self, state?) {
            (
                Self::Tagged,
                AcceptedState::Staged { tag, .. }
                | AcceptedState::Claimed { tag, .. }
                | AcceptedState::Accepted { tag, .. },
            )
            | (Self::Staged, AcceptedState::Staged { tag, .. })
            | (Self::Accepted, AcceptedState::Accepted { tag, .. }) => Some(*tag),
            _ => None,
        }
    }
}

/// Inline min-heap for one set of admission records.
struct Heap<const N: usize> {
    /// Occupied prefix in heap order followed by spare entries.
    rows: [Option<Entry>; N],
    /// Number of occupied entries.
    len: usize,
}
impl<const N: usize> Heap<N> {
    /// Creates an empty heap with room for N records.
    fn new() -> Self {
        Self {
            rows: [None; N],
            len: 0,
        }
    }
    /// Borrows heap storage with the selected membership rule.
    fn view(&mut self, kind: Kind) -> HeapView<'_> {
        HeapView {
            rows: &mut self.rows,
            len: &mut self.len,
            kind,
        }
    }
}

/// Private backing prevents gate adapters from changing index membership independently.
pub(super) struct Indices<const N: usize> {
    /// Head of the reusable slot list.
    free: Option<AdmissionSlot>,
    /// Outstanding tag obligations, including claims.
    tagged: Heap<N>,
    /// Inputs ready for worker transfer.
    staged: Heap<N>,
    /// Payloads ready for machine transfer.
    accepted: Heap<N>,
}
impl<const N: usize> Indices<N> {
    /// Links all initial slots into the free list and starts with empty heaps.
    pub(super) fn new(slots: &mut TinyMapMut<'_, AdmissionSlot, AdmissionEntry>) -> Self {
        let mut keys = slots.keys();
        let free = keys.peek();
        while let Some(key) = keys.next() {
            slots[key].next_free = keys.peek();
        }
        Self {
            free,
            tagged: Heap::new(),
            staged: Heap::new(),
            accepted: Heap::new(),
        }
    }
    /// Borrows all indices for a serialized admission operation.
    pub(super) fn view(&mut self) -> IndexState<'_> {
        IndexState {
            free: &mut self.free,
            tagged: self.tagged.view(Kind::Tagged),
            staged: self.staged.view(Kind::Staged),
            accepted: self.accepted.view(Kind::Accepted),
        }
    }
}

/// Exclusive access to admission indices for either storage backend.
pub(super) struct IndexState<'a> {
    /// Next reusable admission slot.
    free: &'a mut Option<AdmissionSlot>,
    /// Orders all assigned inputs by tag and slot.
    tagged: HeapView<'a>,
    /// Orders typed inputs that await a worker.
    staged: HeapView<'a>,
    /// Orders payload handles that await machine transfer.
    accepted: HeapView<'a>,
}
impl IndexState<'_> {
    /// Returns whether a reservation can reuse an existing slot.
    #[inline]
    pub(super) fn has_free(&self) -> bool {
        self.free.is_some()
    }
    /// Removes the first reusable slot from the free list.
    #[inline]
    pub(super) fn allocate(
        &mut self,
        slots: &mut TinyMapMut<'_, AdmissionSlot, AdmissionEntry>,
    ) -> Option<AdmissionSlot> {
        let key = self.free.take()?;
        *self.free = slots[key].next_free.take();
        Some(key)
    }
    /// Changes membership and state together. Claimed values retain their tagged entry.
    #[inline]
    pub(super) fn replace(
        &mut self,
        slots: &mut TinyMapMut<'_, AdmissionSlot, AdmissionEntry>,
        key: AdmissionSlot,
        next: Option<AcceptedState>,
    ) -> Option<AcceptedState> {
        let old = slots[key].state.take();
        for heap in [&mut self.tagged, &mut self.staged, &mut self.accepted] {
            let before = heap.kind.tag(old.as_ref());
            let after = heap.kind.tag(next.as_ref());
            if before == after {
                continue;
            }
            if before.is_some() {
                heap.remove(slots, key);
            }
            if let Some(tag) = after {
                heap.insert(slots, Entry { tag, slot: key });
            }
        }
        if old.is_some() && next.is_none() && slots[key].generation < u64::MAX {
            slots[key].next_free = self.free.take();
            *self.free = Some(key);
        }
        slots[key].state = next;
        old
    }
    /// Returns the earliest outstanding tag and slot, including claimed inputs.
    #[inline]
    pub(super) fn first_tagged(&self) -> Option<(Tag, AdmissionSlot)> {
        self.tagged.first()
    }
    /// Returns the earliest input available for a worker claim.
    #[inline]
    pub(super) fn first_staged(&self) -> Option<(Tag, AdmissionSlot)> {
        self.staged.first()
    }
    /// Returns the earliest payload available for machine transfer.
    #[inline]
    pub(super) fn first_accepted(&self) -> Option<(Tag, AdmissionSlot)> {
        self.accepted.first()
    }
}

/// Mutable heap access that keeps record positions in sync.
struct HeapView<'a> {
    /// Backing slice with occupied entries at the front.
    rows: &'a mut [Option<Entry>],
    /// Number of entries in heap order.
    len: &'a mut usize,
    /// Membership rule and record position selector.
    kind: Kind,
}
impl HeapView<'_> {
    /// Reads the minimum tag and slot without removing the entry.
    fn first(&self) -> Option<(Tag, AdmissionSlot)> {
        if *self.len == 0 {
            None
        } else {
            self.rows[0].map(|e| (e.tag, e.slot))
        }
    }
    /// Exchanges two entries and updates both record positions.
    fn swap(
        &mut self,
        slots: &mut TinyMapMut<'_, AdmissionSlot, AdmissionEntry>,
        a: usize,
        b: usize,
    ) {
        self.rows.swap(a, b);
        slots[self.rows[a].unwrap().slot].positions[self.kind.position()] = Some(a);
        slots[self.rows[b].unwrap().slot].positions[self.kind.position()] = Some(b);
    }
    /// Moves an entry toward the root until its parent sorts first.
    fn up(&mut self, slots: &mut TinyMapMut<'_, AdmissionSlot, AdmissionEntry>, mut at: usize) {
        while at > 0 {
            let parent = (at - 1) / 2;
            if self.rows[parent] <= self.rows[at] {
                break;
            }
            self.swap(slots, parent, at);
            at = parent;
        }
    }
    /// Adds a record at the end and restores heap order.
    fn insert(&mut self, slots: &mut TinyMapMut<'_, AdmissionSlot, AdmissionEntry>, entry: Entry) {
        let at = *self.len;
        self.rows[at] = Some(entry);
        *self.len += 1;
        slots[entry.slot].positions[self.kind.position()] = Some(at);
        self.up(slots, at);
    }
    /// Removes a record by its stored position and restores heap order.
    fn remove(
        &mut self,
        slots: &mut TinyMapMut<'_, AdmissionSlot, AdmissionEntry>,
        key: AdmissionSlot,
    ) {
        let at = slots[key].positions[self.kind.position()]
            .take()
            .expect("indexed admission");
        *self.len -= 1;
        let last = self.rows[*self.len].take().unwrap();
        if at == *self.len {
            return;
        }
        self.rows[at] = Some(last);
        slots[last.slot].positions[self.kind.position()] = Some(at);
        if at > 0 && self.rows[at] < self.rows[(at - 1) / 2] {
            self.up(slots, at);
            return;
        }
        let mut at = at;
        while let Some(left) = at
            .checked_mul(2)
            .and_then(|v| v.checked_add(1))
            .filter(|v| *v < *self.len)
        {
            let right = left + 1;
            let child = if right < *self.len && self.rows[right] < self.rows[left] {
                right
            } else {
                left
            };
            if self.rows[at] <= self.rows[child] {
                break;
            }
            self.swap(slots, at, child);
            at = child;
        }
    }
}

/// Growable indices for hosted admission records.
#[cfg(feature = "hosted-storage")]
#[derive(Default)]
pub(super) struct LiveIndices {
    /// Head of the reusable slot list.
    free: Option<AdmissionSlot>,
    /// Storage and active length for the tagged, staged and accepted heaps.
    heaps: [(super::alloc::vec::Vec<Option<Entry>>, usize); 3],
}
#[cfg(feature = "hosted-storage")]
impl LiveIndices {
    /// Attempts to reserve space for additional slots in every heap.
    pub(super) fn reserve(&mut self, count: usize) -> bool {
        self.heaps
            .iter_mut()
            .all(|(rows, _)| rows.try_reserve(count).is_ok())
    }
    /// Extends heap storage and links new slots into the free list.
    pub(super) fn extend(
        &mut self,
        slots: &mut TinyMapMut<'_, AdmissionSlot, AdmissionEntry>,
        old: usize,
    ) {
        for (rows, _) in &mut self.heaps {
            rows.resize(slots.len(), None);
        }
        for key in slots.keys().skip(old) {
            slots[key].next_free = self.free.replace(key);
        }
    }
    /// Borrows the hosted indices for one admission operation.
    pub(super) fn view(&mut self) -> IndexState<'_> {
        let [(a, i), (b, j), (c, k)] = &mut self.heaps;
        IndexState {
            free: &mut self.free,
            tagged: HeapView {
                rows: a,
                len: i,
                kind: Kind::Tagged,
            },
            staged: HeapView {
                rows: b,
                len: j,
                kind: Kind::Staged,
            },
            accepted: HeapView {
                rows: c,
                len: k,
                kind: Kind::Accepted,
            },
        }
    }
}
