//! Concrete canonical state borrowed by each machine accounting step.
//!
//! [`SchedulerStorage`](crate::storage::scheduler::SchedulerStorage) joins complete typed state tables, an [`EventQueue`](crate::storage::scheduler::EventQueue), and a [`CommandJournal`](crate::storage::scheduler::CommandJournal).
//! The machine mutates these resources through a temporary [`StorageParts`](crate::storage::scheduler::StorageParts) borrow.
//! Immutable value views expose the same state to callback bindings and completion queries.
//! The storage adapter does not select reactions or execute callbacks.
//!
//! The event queue orders executable events before suspended events, then orders by logical tag and insertion sequence.
//! Modal maintenance and progress scans also inspect occupied queue positions without removing their payloads.
//! The command journal retains report order until the machine applies each command in a later work unit.
//! Rejected queue or journal insertion returns the original owned item.
//!
//! [`InlineSchedulerStorage`](crate::storage::scheduler::InlineSchedulerStorage) keeps all resources inside fixed arrays.
//! [`BorrowedSchedulerStorage`](crate::storage::scheduler::BorrowedSchedulerStorage) initializes domains in memory supplied through [`SchedulerBacking`](crate::storage::scheduler::SchedulerBacking).
//! Both adapters supply a separate typed invocation table with the compiled active capacity.
//! Each occupied row survives callback return until its journal and permits finish accounting.
//! Both adapters implement the same machine contract; admission records remain owned by the separate admission gate.
//!
//! The complete tables have one row for each compiled reactor, reaction, port, action, mode, or scope.
//! Their size follows the checked model, while queue capacity bounds how much future work the model can retain.
//! A port value occupies current-tag storage; an action scheduled for a later tag occupies an event record until delivery.

use crate::{
    error::ExecutionError,
    execution::invocation::{Command, CommandEffect},
    sched::{machine::InvocationSlot, work::*},
    storage::{inline_table, BatchSlot, InlineTable, StorageShape},
    time::Tag,
};
use boomerang_runtime_types::image::*;
mod exact;
pub use exact::{ExactSchedulerStorage, ReadinessIndex};

use core::num::NonZeroUsize;
use tinymap::{TinyMapMut, TinyMapRef};

/// The event store contract used by machine work, modal maintenance, and progress scans.
///
/// Selection orders executable events before suspended events, then orders by tag and sequence.
/// Occupied storage positions form `0..len`; `at` exposes those positions, not a sorted event traversal.
/// Removal can reorder positions, so maintenance must inspect the replacement at a removed position.
/// Rejected insertion returns the unchanged event and its payload ownership.
/// Static implementations keep capacity fixed. Hosted storage can reserve before publication.
pub trait EventQueue {
    /// Maximum occupancy including events consumed within a single turn.
    fn peak_occupancy(&self) -> usize {
        self.len()
    }
    /// Configured hard limit, independent of the currently reserved rows.
    fn enforced_limit(&self) -> Option<usize> {
        Some(self.capacity())
    }
    /// Current allocation, including any unused spare rows.
    fn reserved_capacity(&self) -> usize {
        self.capacity()
    }
    /// Reserve storage before any command in a report commits.
    fn reserve_events(&mut self, additional: usize) -> bool {
        additional <= self.capacity() - self.len()
    }
    /// Returns the fixed capacity.
    fn capacity(&self) -> usize;
    /// Returns the occupied event count, including suspended work.
    fn len(&self) -> usize;
    /// Returns whether no event occupies storage.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Borrows the next event without removing its obligation.
    fn peek(&self) -> Option<&Event>;
    /// Inserts an event or returns its ownership.
    fn push(&mut self, event: Event) -> Result<(), Event>;
    /// Removes the next event.
    fn pop(&mut self) -> Option<Event>;
    /// Returns one occupied heap slot for bounded maintenance scans.
    fn at(&self, index: usize) -> Option<&Event>;
    /// Removes one occupied heap slot. Its replacement still requires inspection.
    fn remove(&mut self, index: usize) -> Option<Event>;
}

/// Ordering contract shared by the event queue and the worker's ready frontier.
pub(crate) trait HeapOrder {
    /// Comparable key that determines which item leaves first.
    type Order: Ord;
    /// Returns the key used for heap comparisons.
    fn heap_order(&self) -> Self::Order;
}

impl HeapOrder for Event {
    type Order = (bool, crate::time::Tag, u64);

    fn heap_order(&self) -> Self::Order {
        self.order()
    }
}

/// Fixed-capacity min-heap with a FIFO path for ordered arrivals.
pub(crate) struct FixedMinHeap<T, const N: usize> {
    /// Fixed slots ordered by the item ordering key.
    slots: [Option<T>; N],
    /// Number of occupied heap slots.
    len: usize,
    /// Physical slot at logical heap position zero.
    head: usize,
    /// Nondecreasing arrivals form both a FIFO and a valid min-heap.
    ordered: bool,
}

impl<T, const N: usize> Default for FixedMinHeap<T, N> {
    /// Creates an empty fixed-capacity event heap.
    fn default() -> Self {
        Self {
            slots: core::array::from_fn(|_| None),
            len: 0,
            head: 0,
            ordered: true,
        }
    }
}

impl<T: HeapOrder, const N: usize> FixedMinHeap<T, N> {
    /// Maps a logical heap index to its slot in the circular array.
    #[inline]
    fn position(&self, index: usize) -> usize {
        let tail = N - self.head;
        if index < tail {
            self.head + index
        } else {
            index - tail
        }
    }

    /// Moves ancestors into the vacant slot until the new key fits.
    fn move_up(&mut self, mut index: usize, item: T) {
        let order = item.heap_order();
        while index > 0 {
            let parent = (index - 1) / 2;
            if self.slots[self.position(parent)]
                .as_ref()
                .unwrap()
                .heap_order()
                <= order
            {
                break;
            }
            let (hole, source) = (self.position(index), self.position(parent));
            self.slots[hole] = self.slots[source].take();
            index = parent;
        }
        let hole = self.position(index);
        self.slots[hole] = Some(item);
    }

    /// Moves the smaller child into the vacant slot until the replacement fits.
    fn move_down(&mut self, mut index: usize, item: T) {
        let order = item.heap_order();
        while index < self.len / 2 {
            let left = index * 2 + 1;
            let right = left + 1;
            let mut child = left;
            let mut child_order = self.slots[self.position(left)]
                .as_ref()
                .unwrap()
                .heap_order();
            if right < self.len {
                let right_order = self.slots[self.position(right)]
                    .as_ref()
                    .unwrap()
                    .heap_order();
                if right_order < child_order {
                    child = right;
                    child_order = right_order;
                }
            }
            if order <= child_order {
                break;
            }
            let (hole, source) = (self.position(index), self.position(child));
            self.slots[hole] = self.slots[source].take();
            index = child;
        }
        let hole = self.position(index);
        self.slots[hole] = Some(item);
    }
    /// Returns the fixed maximum number of stored events.
    pub(crate) fn capacity(&self) -> usize {
        N
    }
    /// Returns the number of occupied heap slots.
    pub(crate) fn len(&self) -> usize {
        self.len
    }
    /// Borrows the earliest event without removing its payload ownership.
    pub(crate) fn peek(&self) -> Option<&T> {
        self.slots.get(self.head).and_then(Option::as_ref)
    }
    /// Inserts one owned event or returns it unchanged when capacity is exhausted.
    pub(crate) fn push(&mut self, event: T) -> Result<(), T> {
        if self.len == N {
            return Err(event);
        }
        let index = self.len;
        self.len += 1;
        if index == 0
            || (self.ordered && self.at(index - 1).unwrap().heap_order() <= event.heap_order())
        {
            let vacant = self.position(index);
            self.slots[vacant] = Some(event);
        } else {
            self.ordered = false;
            self.move_up(index, event);
        }
        Ok(())
    }
    /// Removes the earliest owned event and restores heap order.
    #[inline]
    pub(crate) fn pop(&mut self) -> Option<T> {
        if !self.ordered {
            return self.remove_unordered(0);
        }
        let first = self.slots.get_mut(self.head)?.take()?;
        self.len -= 1;
        self.head = if self.len == 0 { 0 } else { self.position(1) };
        Some(first)
    }
    /// Borrows one occupied slot for bounded maintenance scans.
    pub(crate) fn at(&self, index: usize) -> Option<&T> {
        (index < self.len)
            .then(|| self.slots[self.position(index)].as_ref())
            .flatten()
    }
    /// Removes one indexed event and restores canonical heap order.
    pub(crate) fn remove(&mut self, index: usize) -> Option<T> {
        if index == 0 {
            self.pop()
        } else {
            self.remove_unordered(index)
        }
    }

    /// Removes an indexed item and restores heap order with the last item.
    fn remove_unordered(&mut self, index: usize) -> Option<T> {
        if index >= self.len {
            return None;
        }
        let position = self.position(index);
        let result = self.slots[position].take();
        self.len -= 1;
        if self.len == 0 {
            self.head = 0;
            self.ordered = true;
        } else if index != self.len {
            self.ordered = false;
            let tail = self.position(self.len);
            let item = self.slots[tail].take().expect("occupied final slot");
            if index > 0 && item.heap_order() < self.at((index - 1) / 2).unwrap().heap_order() {
                self.move_up(index, item);
            } else {
                self.move_down(index, item);
            }
        }
        result
    }
}

impl HeapOrder for NonZeroUsize {
    type Order = Self;

    fn heap_order(&self) -> Self::Order {
        *self
    }
}

/// Indexed pending work. The heap tracks nonempty bitmap words in declaration order.
struct IndexFrontier<const W: usize> {
    /// One bit for each pending index.
    bits: [usize; W],
    /// One-based indices of occupied words in a multiword bitmap.
    nonempty: FixedMinHeap<NonZeroUsize, W>,
}

impl<const W: usize> IndexFrontier<W> {
    /// Number of pending indices per bitmap word.
    const WIDTH: usize = usize::BITS as usize;

    /// Creates a frontier with no pending indices.
    fn new() -> Self {
        Self {
            bits: [0; W],
            nonempty: Default::default(),
        }
    }

    /// Marks an index pending without duplicating its word in the heap.
    #[inline]
    fn insert(&mut self, index: usize) {
        let word = index / Self::WIDTH;
        let bits = &mut self.bits[word];
        if W > 1 && *bits == 0 {
            let key = NonZeroUsize::new(word + 1).unwrap();
            assert!(self.nonempty.push(key).is_ok());
        }
        *bits |= 1 << (index % Self::WIDTH);
    }

    /// Removes the lowest pending index and retires any newly empty word.
    #[inline]
    fn pop(&mut self) -> Option<usize> {
        let word = if W <= 1 {
            0
        } else {
            self.nonempty.peek()?.get() - 1
        };
        let bits = self.bits.get_mut(word)?;
        if *bits == 0 {
            return None;
        }
        let index = bits.trailing_zeros() as usize;
        *bits &= *bits - 1;
        if W > 1 && *bits == 0 {
            self.nonempty.pop();
        }
        Some(word * Self::WIDTH + index)
    }
}

/// Ports that received a value since their last cleanup, in ascending declaration order.
struct CurrentPortIndex<const W: usize>(IndexFrontier<W>);

impl<const W: usize> Default for CurrentPortIndex<W> {
    fn default() -> Self {
        Self(IndexFrontier::new())
    }
}

impl<const W: usize> CurrentPortIndex<W> {
    /// Marks a port as a cleanup candidate. Repeated writes retain one entry.
    #[inline]
    fn insert(&mut self, port: PortIndex) {
        self.0.insert(port.as_u32() as usize);
    }

    /// Removes the least remaining port index.
    #[inline]
    fn pop(&mut self) -> Option<PortIndex> {
        self.0.pop().map(|index| PortIndex::new(index as u32))
    }
}

/// Allocation-free readiness index for route-free, mode-free sequential execution.
///
/// The machine owns readiness. This index caches the positions of ready reaction rows
/// in compiler order so dispatch does not scan unrelated rows.
pub struct RankedReady<const R: usize, const W: usize> {
    /// Compiler rank for each reaction index.
    ranks: &'static [u32; R],
    /// Reaction index for each compiler rank.
    reactions: &'static [ReactionIndex; R],
    /// Ranks that await dispatch.
    pending: IndexFrontier<W>,
}

impl<const R: usize, const W: usize> RankedReady<R, W> {
    /// Creates an empty index from mutually inverse compiler rank tables.
    pub fn new(ranks: &'static [u32; R], reactions: &'static [ReactionIndex; R]) -> Self {
        Self {
            ranks,
            reactions,
            pending: IndexFrontier::new(),
        }
    }

    /// Marks a reaction's rank ready. Repeated insertion preserves one pending entry.
    #[inline]
    pub fn insert(&mut self, reaction: ReactionIndex) {
        self.pending
            .insert(self.ranks[reaction.as_u32() as usize] as usize);
    }

    /// Removes the first ready reaction in compiler order.
    #[inline]
    pub fn pop(&mut self) -> Option<ReactionIndex> {
        self.pending.pop().map(|rank| self.reactions[rank])
    }
}

/// The fixed-array scheduler event queue ordered by suspension, tag, and sequence.
#[derive(Default)]
pub struct EventHeap<const N: usize>(FixedMinHeap<Event, N>, #[cfg(feature = "telemetry")] usize);

impl<const N: usize> EventQueue for EventHeap<N> {
    #[cfg(feature = "telemetry")]
    fn peak_occupancy(&self) -> usize {
        self.1
    }
    fn capacity(&self) -> usize {
        self.0.capacity()
    }
    fn len(&self) -> usize {
        self.0.len()
    }
    fn peek(&self) -> Option<&Event> {
        self.0.peek()
    }
    fn push(&mut self, event: Event) -> Result<(), Event> {
        self.0.push(event)?;
        #[cfg(feature = "telemetry")]
        {
            self.1 = self.1.max(self.0.len());
        }
        Ok(())
    }
    fn pop(&mut self) -> Option<Event> {
        self.0.pop()
    }
    fn at(&self, index: usize) -> Option<&Event> {
        self.0.at(index)
    }
    fn remove(&mut self, index: usize) -> Option<Event> {
        self.0.remove(index)
    }
}

/// FIFO command storage between accepted invocation reports and later machine work units.
///
/// The machine validates a complete report before transferring its commands here.
/// `push` appends in report order; `pop` returns the oldest unapplied command.
/// Capacity remains fixed, and rejection returns the unchanged owned command.
pub trait CommandJournal {
    /// Reserve a complete invocation. Static storage enforces the compiled bound.
    fn reserve_report(&mut self, count: usize, bound: usize) -> bool {
        count <= bound && count <= self.capacity()
    }
    /// Returns the fixed capacity.
    fn capacity(&self) -> usize;
    /// Returns the pending command count.
    fn len(&self) -> usize;
    /// Returns whether no command remains.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Reports whether the journal can retain effect plans before materialization.
    fn supports_effect_plans(&self) -> bool {
        false
    }
    /// Appends effect metadata to a provisional result without moving a payload.
    fn plan_effect(&mut self, _effect: CommandEffect) -> bool {
        false
    }
    /// Retains a checked nonmodal action tag alongside its effect.
    fn plan_at(&mut self, effect: CommandEffect, _tag: Option<Tag>) -> bool {
        self.plan_effect(effect)
    }
    /// Takes a planned effect and its checked action tag together.
    fn pop_planned_at(&mut self) -> Option<(CommandEffect, Option<Tag>)> {
        self.pop_planned().map(|effect| (effect, None))
    }
    /// Borrows the next validated effect when its concrete value still belongs to the binding.
    fn planned_front(&self) -> Option<CommandEffect> {
        None
    }
    /// Retires the next planned effect after the binding transfers or releases its value.
    fn pop_planned(&mut self) -> Option<CommandEffect> {
        None
    }
    /// Replaces a planned effect with its matching materialized command.
    fn fill_effect(&mut self, _index: usize, command: Command) -> Result<(), Command> {
        Err(command)
    }
    /// Removes provisional entries until a command transfers back to the binding.
    fn cancel_provisional(&mut self) -> Option<Command> {
        self.pop()
    }
    /// Appends one owned command.
    fn push(&mut self, command: Command) -> Result<(), Command>;
    /// Removes one command in report order.
    fn pop(&mut self) -> Option<Command>;
}

/// Each slot owns either a validated effect plan or its materialized command.
enum JournalEntry {
    /// Validated effect without a resolved delivery tag.
    Planned(CommandEffect),
    /// Action schedule with a delivery tag from validation.
    Schedule {
        /// Action that receives the event.
        action: ActionIndex,
        /// Delay requested by the callback.
        delay: core::time::Duration,
        /// Resolved delivery time after scheduling checks.
        tag: Tag,
    },
    /// Materialized command that owns its payload, if any.
    Ready(Command),
}

impl JournalEntry {
    /// Returns the effect and optional delivery tag before materialization.
    fn plan(&self) -> Option<(CommandEffect, Option<Tag>)> {
        match *self {
            Self::Planned(effect) => Some((effect, None)),
            Self::Schedule { action, delay, tag } => {
                Some((CommandEffect::Schedule { action, delay }, Some(tag)))
            }
            Self::Ready(_) => None,
        }
    }
}

/// A fixed-array FIFO ring for commands already accepted by the machine.
///
/// It differs from the binding's invocation buffer: these commands now belong to scheduler state.
/// Ordinary work applies one command per journal step; shutdown cleanup returns any owned payload for release.
pub struct Journal<const N: usize> {
    /// Fixed ring buffer of commands owned by the machine.
    slots: [Option<JournalEntry>; N],
    /// Index of the next command to apply.
    read: usize,
    /// Number of commands that remain in the journal.
    len: usize,
}

impl<const N: usize> Default for Journal<N> {
    /// Creates an empty fixed-capacity command ring.
    fn default() -> Self {
        Self {
            slots: core::array::from_fn(|_| None),
            read: 0,
            len: 0,
        }
    }
}
impl<const N: usize> CommandJournal for Journal<N> {
    /// Returns the fixed maximum number of stored commands.
    fn capacity(&self) -> usize {
        N
    }
    /// Returns the number of commands that remain unapplied.
    fn len(&self) -> usize {
        self.len
    }
    fn supports_effect_plans(&self) -> bool {
        true
    }
    fn plan_effect(&mut self, effect: CommandEffect) -> bool {
        self.plan_at(effect, None)
    }
    fn plan_at(&mut self, effect: CommandEffect, tag: Option<Tag>) -> bool {
        if self.len == N {
            return false;
        }
        let plan = match (effect, tag) {
            (CommandEffect::Schedule { action, delay }, Some(tag)) => {
                JournalEntry::Schedule { action, delay, tag }
            }
            _ => JournalEntry::Planned(effect),
        };
        self.slots[(self.read + self.len) % N] = Some(plan);
        self.len += 1;
        true
    }
    fn planned_front(&self) -> Option<CommandEffect> {
        self.slots
            .get(self.read)?
            .as_ref()?
            .plan()
            .map(|(effect, _)| effect)
    }
    fn pop_planned(&mut self) -> Option<CommandEffect> {
        self.pop_planned_at().map(|(effect, _)| effect)
    }
    fn pop_planned_at(&mut self) -> Option<(CommandEffect, Option<Tag>)> {
        let plan = self.slots.get(self.read)?.as_ref()?.plan()?;
        self.remove_front();
        Some(plan)
    }
    fn fill_effect(&mut self, index: usize, command: Command) -> Result<(), Command> {
        if index >= self.len {
            return Err(command);
        }
        let slot = &mut self.slots[(self.read + index) % N];
        if !matches!(slot.as_ref().and_then(JournalEntry::plan), Some((effect, _)) if effect == command.effect())
        {
            return Err(command);
        }
        *slot = Some(JournalEntry::Ready(command));
        Ok(())
    }
    fn cancel_provisional(&mut self) -> Option<Command> {
        while let Some(entry) = self.remove_front() {
            if let JournalEntry::Ready(command) = entry {
                return Some(command);
            }
        }
        None
    }
    /// Appends one owned command or returns it when the journal is full.
    fn push(&mut self, command: Command) -> Result<(), Command> {
        if self.len == N {
            return Err(command);
        }
        self.slots[(self.read + self.len) % N] = Some(JournalEntry::Ready(command));
        self.len += 1;
        Ok(())
    }
    /// Removes the oldest command and transfers its payload ownership.
    fn pop(&mut self) -> Option<Command> {
        match self.remove_front()? {
            JournalEntry::Ready(command) => Some(command),
            JournalEntry::Planned(_) | JournalEntry::Schedule { .. } => {
                unreachable!("publication requires a materialized journal")
            }
        }
    }
}

impl<const N: usize> Journal<N> {
    /// Takes the oldest plan or command and advances the ring cursor.
    fn remove_front(&mut self) -> Option<JournalEntry> {
        if self.len == 0 {
            return None;
        }
        let c = self.slots[self.read].take();
        self.read = (self.read + 1) % N;
        self.len -= 1;
        c
    }
}

/// Temporary mutable views used by one machine accounting operation.
///
/// Every view references the same canonical rows exposed by [`SchedulerStorage`].
/// The borrow transfers no resource ownership and ends before callback bindings read input values.
pub struct StorageParts<'a, Q: EventQueue + ?Sized, J: CommandJournal + ?Sized> {
    /// Complete reactor domain.
    pub reactors: TinyMapMut<'a, ReactorIndex, ReactorState>,
    /// Complete action domain.
    pub actions: TinyMapMut<'a, ActionIndex, ActionState>,
    /// Complete port domain.
    pub ports: TinyMapMut<'a, PortIndex, PortState>,
    /// Complete mode domain.
    pub modes: TinyMapMut<'a, ModeIndex, ModeState>,
    /// Complete scope domain.
    pub scopes: TinyMapMut<'a, ScopeIndex, ScopeState>,
    /// Complete reaction domain.
    pub reactions: TinyMapMut<'a, ReactionIndex, ReactionState>,
    /// Fixed active-invocation lanes, independent of model domains.
    pub invocations: TinyMapMut<'a, BatchSlot, InvocationSlot>,
    /// Bounded event storage.
    pub events: &'a mut Q,
    /// Pre-reserved pending-report storage.
    pub commands: &'a mut J,
}

/// The machine's concrete storage boundary.
///
/// Generated Enclaves select independent domain dimensions for [`ExactSchedulerStorage`].
/// The runtime also supplies [`InlineSchedulerStorage`] for handwritten applications and tests.
///
/// `parts` and all immutable value views must reference the same canonical state with stable typed domains.
/// `shape` reports dimensions for validation; it does not establish that validation succeeded.
/// Static implementations use fixed storage. Hosted implementations can grow between borrows.
pub trait SchedulerStorage {
    /// Event queue retained by mutable views without erasing its implementation type.
    type Events: EventQueue + ?Sized;

    /// Command journal retained by mutable views without erasing its implementation type.
    type Commands: CommandJournal + ?Sized;

    /// The backing has exactly one invocation slot. Its row is sufficient to determine batch state.
    const SINGLE_LANE: bool = false;

    /// Whether this storage supplies the compiler-ranked readiness index.
    const RANKED_READY: bool = false;

    /// Checks that this backing orders reactions according to the supplied schedule.
    /// The machine calls this once during setup for ranked storage.
    fn ranked_ready_matches(&self, _schedule: &LocalScheduleView<'_>) -> bool {
        false
    }

    /// Indexes a ready row for ranked dispatch.
    fn insert_ranked_ready(&mut self, _reaction: ReactionIndex) {
        unreachable!("ranked readiness storage is unavailable")
    }

    /// Removes the earliest indexed reaction in compiler order.
    fn pop_ranked_ready(&mut self) -> Option<ReactionIndex> {
        unreachable!("ranked readiness storage is unavailable")
    }

    /// Records the first current-tag publication into an empty port row.
    fn mark_current_port(&mut self, _port: PortIndex) {}

    /// Takes the next cleanup candidate in ascending port order.
    /// Storage without a sparse index advances one row in the supplied scan.
    fn next_cleanup_port(&mut self, scan: &mut tinymap::Keys<PortIndex>) -> Option<PortIndex> {
        scan.next()
    }

    /// Reports domain cardinalities and resource capacities for machine setup validation.
    fn shape(&self) -> StorageShape;
    /// Reborrows canonical storage without transferring ownership.
    fn parts(&mut self) -> StorageParts<'_, Self::Events, Self::Commands>;
    /// Borrows the canonical invocation lanes for ticket validation.
    fn invocation_values(&self) -> TinyMapRef<'_, BatchSlot, InvocationSlot>;
    /// Borrows the action values outside mutation and admission gates.
    fn action_values(&self) -> TinyMapRef<'_, ActionIndex, ActionState>;
    /// Borrows current-tag port values outside mutation and admission gates.
    fn port_values(&self) -> TinyMapRef<'_, PortIndex, PortState>;
    /// Borrows canonical progress and direct-effect summaries.
    fn reactor_values(&self) -> TinyMapRef<'_, ReactorIndex, ReactorState>;
}

/// Keep fixed tables in the caller's stack frame when a generated runner constructs its application.
impl<S: SchedulerStorage> SchedulerStorage for &mut S {
    type Events = S::Events;
    type Commands = S::Commands;
    const SINGLE_LANE: bool = S::SINGLE_LANE;
    const RANKED_READY: bool = S::RANKED_READY;
    fn ranked_ready_matches(&self, schedule: &LocalScheduleView<'_>) -> bool {
        (**self).ranked_ready_matches(schedule)
    }
    fn insert_ranked_ready(&mut self, reaction: ReactionIndex) {
        (**self).insert_ranked_ready(reaction)
    }
    fn pop_ranked_ready(&mut self) -> Option<ReactionIndex> {
        (**self).pop_ranked_ready()
    }
    fn mark_current_port(&mut self, port: PortIndex) {
        (**self).mark_current_port(port)
    }
    fn next_cleanup_port(&mut self, scan: &mut tinymap::Keys<PortIndex>) -> Option<PortIndex> {
        (**self).next_cleanup_port(scan)
    }
    fn shape(&self) -> StorageShape {
        (**self).shape()
    }
    fn parts(&mut self) -> StorageParts<'_, Self::Events, Self::Commands> {
        (**self).parts()
    }
    fn invocation_values(&self) -> TinyMapRef<'_, BatchSlot, InvocationSlot> {
        (**self).invocation_values()
    }
    fn action_values(&self) -> TinyMapRef<'_, ActionIndex, ActionState> {
        (**self).action_values()
    }
    fn port_values(&self) -> TinyMapRef<'_, PortIndex, PortState> {
        (**self).port_values()
    }
    fn reactor_values(&self) -> TinyMapRef<'_, ReactorIndex, ReactorState> {
        (**self).reactor_values()
    }
}

/// Canonical scheduler storage with fixed inline capacity for each resource family.
///
/// `D` independently bounds every complete reactor, action, port, mode, scope, and reaction domain.
/// `C` independently bounds the event heap and command journal.
/// `B` bounds invocation lanes and defaults to one for sequential consumers.
/// Each domain still contains exactly the rows in the checked image; admission slots live in the separate gate.
pub struct InlineSchedulerStorage<const D: usize, const C: usize, const B: usize = 1> {
    /// Complete canonical reactor state domain.
    reactors: InlineTable<ReactorIndex, ReactorState, D>,
    /// Complete action domain with current-tag payload ownership.
    actions: InlineTable<ActionIndex, ActionState, D>,
    /// Complete port domain with current-tag payload ownership.
    ports: InlineTable<PortIndex, PortState, D>,
    /// Complete mode domain with first-entry state.
    modes: InlineTable<ModeIndex, ModeState, D>,
    /// Complete scope domain with activation and suspension state.
    scopes: InlineTable<ScopeIndex, ScopeState, D>,
    /// Complete reaction domain with ready and invocation state.
    reactions: InlineTable<ReactionIndex, ReactionState, D>,
    /// Fixed active-invocation lanes.
    invocations: InlineTable<BatchSlot, InvocationSlot, B>,
    /// Bounded queue of owned logical events.
    events: EventHeap<C>,
    /// Bounded journal of commands returned by the active invocation.
    commands: Journal<C>,
    /// Declared admission capacity reported during storage validation.
    admissions: usize,
}

impl<const D: usize, const C: usize, const B: usize> InlineSchedulerStorage<D, C, B> {
    /// Builds complete typed domains before sealing their storage.
    pub fn new(image: &LocalScheduleView<'_>) -> Result<Self, ExecutionError> {
        let e = image.enclave();
        Ok(Self {
            reactors: inline_table(e.reactors().len(), |r| ReactorState {
                mode: e.reactors()[r].initial_mode(),
                ..ReactorState::default()
            })?,
            actions: inline_table(e.actions().len(), |_| ActionState::default())?,
            ports: inline_table(e.ports().len(), |_| PortState::default())?,
            modes: inline_table(e.modes().len(), |_| ModeState::default())?,
            scopes: inline_table(e.scopes().len(), |s| ScopeState {
                active: e.scopes()[s].mode().is_none(),
                ..ScopeState::default()
            })?,
            reactions: inline_table(e.reactions().len(), |_| ReactionState::default())?,
            invocations: inline_table(
                image.local().capacities.active_invocations as usize,
                |_| InvocationSlot::default(),
            )?,
            events: EventHeap::default(),
            commands: Journal::default(),
            admissions: image.local().capacities.admissions as usize,
        })
    }
}

impl<const D: usize, const C: usize, const B: usize> SchedulerStorage
    for InlineSchedulerStorage<D, C, B>
{
    type Events = EventHeap<C>;
    type Commands = Journal<C>;
    const SINGLE_LANE: bool = B == 1;

    /// Reports complete typed domain lengths and declared resource capacities.
    fn shape(&self) -> StorageShape {
        StorageShape {
            reactors: self.reactors.len(),
            actions: self.actions.len(),
            modes: self.modes.len(),
            scopes: self.scopes.len(),
            reactions: self.reactions.len(),
            events: C,
            commands: C,
            admissions: self.admissions,
            active_invocations: self.invocations.len(),
        }
    }
    /// Borrows mutable canonical rows, event storage, and the command journal.
    fn parts(&mut self) -> StorageParts<'_, Self::Events, Self::Commands> {
        StorageParts {
            reactors: self.reactors.as_mut(),
            actions: self.actions.as_mut(),
            ports: self.ports.as_mut(),
            modes: self.modes.as_mut(),
            scopes: self.scopes.as_mut(),
            reactions: self.reactions.as_mut(),
            invocations: self.invocations.as_mut(),
            events: &mut self.events,
            commands: &mut self.commands,
        }
    }
    /// Borrows invocation identities without changing their ownership stage.
    fn invocation_values(&self) -> TinyMapRef<'_, BatchSlot, InvocationSlot> {
        self.invocations.as_ref()
    }
    /// Borrows current-tag action payload identities.
    fn action_values(&self) -> TinyMapRef<'_, ActionIndex, ActionState> {
        self.actions.as_ref()
    }
    /// Borrows current-tag port payload identities.
    fn port_values(&self) -> TinyMapRef<'_, PortIndex, PortState> {
        self.ports.as_ref()
    }
    /// Borrows canonical reactor modes, progress, and effect summaries.
    fn reactor_values(&self) -> TinyMapRef<'_, ReactorIndex, ReactorState> {
        self.reactors.as_ref()
    }
}

/// Memory supplied by an integrator for every complete canonical scheduler domain.
///
/// Each field provides backing for the matching compiled key domain.
/// The borrowed adapter initializes and owns those row values while retaining the caller's memory borrow.
pub struct SchedulerBacking<'a> {
    /// Uninitialized complete reactor rows.
    pub reactors: &'a mut [core::mem::MaybeUninit<ReactorState>],
    /// Uninitialized complete action rows.
    pub actions: &'a mut [core::mem::MaybeUninit<ActionState>],
    /// Uninitialized complete port rows.
    pub ports: &'a mut [core::mem::MaybeUninit<PortState>],
    /// Uninitialized complete mode rows.
    pub modes: &'a mut [core::mem::MaybeUninit<ModeState>],
    /// Uninitialized complete scope rows.
    pub scopes: &'a mut [core::mem::MaybeUninit<ScopeState>],
    /// Uninitialized complete reaction rows.
    pub reactions: &'a mut [core::mem::MaybeUninit<ReactionState>],
    /// Uninitialized invocation lanes with the compiled active capacity.
    pub invocations: &'a mut [core::mem::MaybeUninit<InvocationSlot>],
    /// Caller-owned bounded event heap.
    pub events: &'a mut dyn EventQueue,
    /// Caller-owned bounded report journal.
    pub commands: &'a mut dyn CommandJournal,
}

/// Canonical scheduler rows initialized in caller-owned backing memory.
///
/// Backing domain lengths must exactly match the checked image.
/// The adapter retains those memory borrows and owns initialized row values; its event heap and command journal are supplied separately.
/// It implements the same mutation and value-view contract as [`InlineSchedulerStorage`].
pub struct BorrowedSchedulerStorage<'a> {
    /// Complete canonical reactor state domain.
    reactors: crate::storage::BorrowedTable<'a, ReactorIndex, ReactorState>,
    /// Complete action domain with current-tag payload ownership.
    actions: crate::storage::BorrowedTable<'a, ActionIndex, ActionState>,
    /// Complete port domain with current-tag payload ownership.
    ports: crate::storage::BorrowedTable<'a, PortIndex, PortState>,
    /// Complete mode domain with first-entry state.
    modes: crate::storage::BorrowedTable<'a, ModeIndex, ModeState>,
    /// Complete scope domain with activation and suspension state.
    scopes: crate::storage::BorrowedTable<'a, ScopeIndex, ScopeState>,
    /// Complete reaction domain with ready and invocation state.
    reactions: crate::storage::BorrowedTable<'a, ReactionIndex, ReactionState>,
    /// Fixed active-invocation lanes.
    invocations: crate::storage::BorrowedTable<'a, BatchSlot, InvocationSlot>,
    /// Bounded queue of owned logical events.
    events: &'a mut dyn EventQueue,
    /// Bounded journal of commands returned by the active invocation.
    commands: &'a mut dyn CommandJournal,
    /// Declared admission capacity reported during storage validation.
    admissions: usize,
}

impl<'a> BorrowedSchedulerStorage<'a> {
    /// Checks domain backing lengths, initializes every row, and retains the resulting memory borrows.
    ///
    /// Each complete domain must have exactly its compiled length, unlike the prefix-oriented [`crate::storage::borrowed_table`] helper.
    /// The supplied event and command resources remain subject to machine capacity and empty-initial-state checks.
    pub fn new(
        image: &LocalScheduleView<'_>,
        backing: SchedulerBacking<'a>,
    ) -> Result<Self, ExecutionError> {
        use crate::storage::borrowed_table;
        use tinymap::BorrowedStorage;
        let e = image.enclave();
        let lengths = [
            (
                backing.invocations.len(),
                image.local().capacities.active_invocations as usize,
            ),
            (backing.reactors.len(), e.reactors().len()),
            (backing.actions.len(), e.actions().len()),
            (backing.ports.len(), e.ports().len()),
            (backing.modes.len(), e.modes().len()),
            (backing.scopes.len(), e.scopes().len()),
            (backing.reactions.len(), e.reactions().len()),
        ];
        if lengths.iter().any(|(actual, required)| actual != required) {
            return Err(ExecutionError::Capacity {
                resource: "borrowed domain",
            });
        }
        Ok(Self {
            reactors: borrowed_table(
                BorrowedStorage::new(backing.reactors),
                e.reactors().len(),
                |r| ReactorState {
                    mode: e.reactors()[r].initial_mode(),
                    ..ReactorState::default()
                },
            )?,
            actions: borrowed_table(
                BorrowedStorage::new(backing.actions),
                e.actions().len(),
                |_| ActionState::default(),
            )?,
            ports: borrowed_table(BorrowedStorage::new(backing.ports), e.ports().len(), |_| {
                PortState::default()
            })?,
            modes: borrowed_table(BorrowedStorage::new(backing.modes), e.modes().len(), |_| {
                ModeState::default()
            })?,
            scopes: borrowed_table(
                BorrowedStorage::new(backing.scopes),
                e.scopes().len(),
                |_| ScopeState::default(),
            )?,
            reactions: borrowed_table(
                BorrowedStorage::new(backing.reactions),
                e.reactions().len(),
                |_| ReactionState::default(),
            )?,
            invocations: borrowed_table(
                BorrowedStorage::new(backing.invocations),
                image.local().capacities.active_invocations as usize,
                |_| InvocationSlot::default(),
            )?,
            events: backing.events,
            commands: backing.commands,
            admissions: image.local().capacities.admissions as usize,
        })
    }
}

impl<'a> SchedulerStorage for BorrowedSchedulerStorage<'a> {
    type Events = dyn EventQueue + 'a;
    type Commands = dyn CommandJournal + 'a;

    /// Reports complete typed domain lengths and declared resource capacities.
    fn shape(&self) -> StorageShape {
        StorageShape {
            reactors: self.reactors.len(),
            actions: self.actions.len(),
            modes: self.modes.len(),
            scopes: self.scopes.len(),
            reactions: self.reactions.len(),
            events: self.events.capacity(),
            commands: self.commands.capacity(),
            admissions: self.admissions,
            active_invocations: self.invocations.len(),
        }
    }
    /// Borrows mutable canonical rows, event storage, and the command journal.
    fn parts(&mut self) -> StorageParts<'_, Self::Events, Self::Commands> {
        StorageParts {
            reactors: self.reactors.as_mut(),
            actions: self.actions.as_mut(),
            ports: self.ports.as_mut(),
            modes: self.modes.as_mut(),
            scopes: self.scopes.as_mut(),
            reactions: self.reactions.as_mut(),
            invocations: self.invocations.as_mut(),
            events: self.events,
            commands: self.commands,
        }
    }
    /// Borrows invocation identities without changing their ownership stage.
    fn invocation_values(&self) -> TinyMapRef<'_, BatchSlot, InvocationSlot> {
        self.invocations.as_ref()
    }
    /// Borrows current-tag action payload identities.
    fn action_values(&self) -> TinyMapRef<'_, ActionIndex, ActionState> {
        self.actions.as_ref()
    }
    /// Borrows current-tag port payload identities.
    fn port_values(&self) -> TinyMapRef<'_, PortIndex, PortState> {
        self.ports.as_ref()
    }
    /// Borrows canonical reactor modes, progress, and effect summaries.
    fn reactor_values(&self) -> TinyMapRef<'_, ReactorIndex, ReactorState> {
        self.reactors.as_ref()
    }
}

#[cfg(test)]
mod ranked_ready_tests {
    use super::*;

    #[test]
    fn wrapped_arrivals_remain_ordered_after_priority_and_indexed_removal() {
        let mut heap = FixedMinHeap::<NonZeroUsize, 5>::default();
        let value = |n| NonZeroUsize::new(n).unwrap();
        for n in 3..=7 {
            heap.push(value(n)).unwrap();
        }
        for n in 3..=5 {
            assert_eq!(heap.pop(), Some(value(n)));
        }
        heap.push(value(8)).unwrap();
        heap.push(value(9)).unwrap();
        heap.push(value(1)).unwrap();
        let removed = *heap.at(2).unwrap();
        assert_eq!(heap.remove(2), Some(removed));
        for expected in [1, 6, 7, 8, 9]
            .map(value)
            .into_iter()
            .filter(|&n| n != removed)
        {
            assert_eq!(heap.pop(), Some(expected));
        }
        assert_eq!(heap.pop(), None);
    }

    #[test]
    fn frontier_drains_only_nonempty_words_in_order() {
        let width = IndexFrontier::<3>::WIDTH;
        let mut frontier = IndexFrontier::<3>::new();
        for index in [2 * width + 5, width + 8, 3, width + 1, 3] {
            frontier.insert(index);
        }
        assert_eq!(frontier.pop(), Some(3));
        frontier.insert(5);
        assert_eq!(frontier.pop(), Some(5));
        assert_eq!(frontier.pop(), Some(width + 1));
        assert_eq!(frontier.pop(), Some(width + 8));
        assert_eq!(frontier.pop(), Some(2 * width + 5));
        assert_eq!(frontier.pop(), None);
    }
}
