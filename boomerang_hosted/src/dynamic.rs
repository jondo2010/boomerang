//! Caller-owned storage for logical execution. Row identities never depend on addresses.
use boomerang_runtime::{
    error::ExecutionError,
    execution::invocation::Command,
    sched::{machine::InvocationSlot, work::*},
    storage::{scheduler::*, PayloadSlot, Slot, TableStorage},
};
use boomerang_runtime_types::image::LocalScheduleView;
use std::{collections::VecDeque, mem::MaybeUninit};
use tinymap::{Key, TinyMapMut, TinyMapRef};

/// Optional ceilings for a live logical run. Each ceiling includes the initial reservation.
#[derive(Default, Clone, Copy, Debug)]
pub struct StorageLimits {
    /// Maximum queued events, including suspended events.
    pub events: Option<usize>,
    /// Maximum commands returned by one invocation.
    pub commands: Option<usize>,
    /// Maximum simultaneous pooled values.
    pub payloads: Option<usize>,
}

/// Growable payload rows. A mutable borrow excludes active payload readers.
pub struct PayloadRows<T>(Vec<Slot<T>>, usize);
impl<T> PayloadRows<T> {
    /// Reserve the initial pool before the first constructor.
    pub fn new(size: usize, limit: Option<usize>) -> Result<Self, ExecutionError> {
        let mut rows = Self(
            Vec::new(),
            limit
                .unwrap_or(PayloadSlot::MAX_LEN)
                .min(PayloadSlot::MAX_LEN),
        );
        if !rows.try_extend(size) {
            return Err(ExecutionError::Capacity {
                resource: "payloads",
            });
        }
        Ok(rows)
    }
}
impl<T> TableStorage<PayloadSlot, Slot<T>> for PayloadRows<T> {
    fn view(&self) -> TinyMapRef<'_, PayloadSlot, Slot<T>> {
        TinyMapRef::from_slice(&self.0)
    }
    fn view_mut(&mut self) -> TinyMapMut<'_, PayloadSlot, Slot<T>> {
        TinyMapMut::from_slice(&mut self.0)
    }
    fn try_extend(&mut self, extra: usize) -> bool {
        if extra > self.1 - self.0.len() || self.0.try_reserve(extra).is_err() {
            return false;
        }
        self.0.resize_with(self.0.len() + extra, Slot::default);
        true
    }
}
/// Stores events in reverse execution order with a limit and peak occupancy.
struct Events(Vec<Event>, usize, usize);
impl EventQueue for Events {
    fn peak_occupancy(&self) -> usize {
        self.2
    }
    fn enforced_limit(&self) -> Option<usize> {
        (self.1 != usize::MAX).then_some(self.1)
    }
    fn reserved_capacity(&self) -> usize {
        self.0.capacity()
    }
    fn capacity(&self) -> usize {
        self.0.capacity().min(self.1)
    }
    fn len(&self) -> usize {
        self.0.len()
    }
    fn reserve_events(&mut self, n: usize) -> bool {
        n <= self.1 - self.len() && self.0.try_reserve(n).is_ok()
    }
    fn peek(&self) -> Option<&Event> {
        self.0.last()
    }
    fn at(&self, i: usize) -> Option<&Event> {
        self.0.get(i)
    }
    fn pop(&mut self) -> Option<Event> {
        self.0.pop()
    }
    fn remove(&mut self, i: usize) -> Option<Event> {
        (i < self.len()).then(|| self.0.remove(i))
    }
    fn push(&mut self, event: Event) -> Result<(), Event> {
        if !self.reserve_events(1) {
            return Err(event);
        }
        let i = self
            .0
            .partition_point(|other| other.order() > event.order());
        self.0.insert(i, event);
        self.2 = self.2.max(self.0.len());
        Ok(())
    }
}
/// Stores commands in submission order with a configured limit.
struct Commands(VecDeque<Command>, usize);
impl CommandJournal for Commands {
    fn capacity(&self) -> usize {
        self.0.capacity().min(self.1)
    }
    fn len(&self) -> usize {
        self.0.len()
    }
    fn reserve_report(&mut self, n: usize, _: usize) -> bool {
        n <= self.1 - self.len() && self.0.try_reserve(n).is_ok()
    }
    fn push(&mut self, c: Command) -> Result<(), Command> {
        if self.len() == self.capacity() {
            return Err(c);
        }
        self.0.push_back(c);
        Ok(())
    }
    fn pop(&mut self) -> Option<Command> {
        self.0.pop_front()
    }
}
/// Reserves uninitialized scheduler rows or reports a capacity error.
fn rows<T>(len: usize) -> Result<Vec<MaybeUninit<T>>, ExecutionError> {
    let mut v = Vec::new();
    v.try_reserve_exact(len)
        .map_err(|_| ExecutionError::Capacity {
            resource: "local rows",
        })?;
    v.resize_with(len, MaybeUninit::uninit);
    Ok(v)
}
/// Exact topology domains and growable resources for the hosted driver.
pub struct LocalStorage {
    /// State slots for local reactor instances.
    reactors: Vec<MaybeUninit<ReactorState>>,
    /// Action state indexed by local action.
    actions: Vec<MaybeUninit<ActionState>>,
    /// Port state indexed by local port.
    ports: Vec<MaybeUninit<PortState>>,
    /// State slots for mode activation.
    modes: Vec<MaybeUninit<ModeState>>,
    /// State slots for modal scopes.
    scopes: Vec<MaybeUninit<ScopeState>>,
    /// State slots for reaction scheduling.
    reactions: Vec<MaybeUninit<ReactionState>>,
    /// Slots for invocations that the scheduler tracks concurrently.
    invocations: Vec<MaybeUninit<InvocationSlot>>,
    /// Pending events with the configured occupancy limit.
    events: Events,
    /// Reports that await ordered command application.
    commands: Commands,
}
impl LocalStorage {
    /// Allocate all initial reservations before invoking factories.
    pub fn new(
        image: &LocalScheduleView<'_>,
        limits: StorageLimits,
    ) -> Result<Self, ExecutionError> {
        let e = image.enclave();
        let c = &image.local().capacities;
        let mut events = Events(Vec::new(), limits.events.unwrap_or(usize::MAX), 0);
        let mut commands = Commands(VecDeque::new(), limits.commands.unwrap_or(usize::MAX));
        if !events.reserve_events(c.events as usize)
            || !commands.reserve_report(c.commands_per_invocation as usize, 0)
        {
            return Err(ExecutionError::Capacity {
                resource: "local queues",
            });
        }
        Ok(Self {
            reactors: rows(e.reactors().len())?,
            actions: rows(e.actions().len())?,
            ports: rows(e.ports().len())?,
            modes: rows(e.modes().len())?,
            scopes: rows(e.scopes().len())?,
            reactions: rows(e.reactions().len())?,
            invocations: rows(c.active_invocations as usize)?,
            events,
            commands,
        })
    }
    /// Initialize scheduler rows in the owner's backing memory.
    pub fn bind(
        &mut self,
        image: &LocalScheduleView<'_>,
    ) -> Result<BorrowedSchedulerStorage<'_>, ExecutionError> {
        BorrowedSchedulerStorage::new(
            image,
            SchedulerBacking {
                reactors: &mut self.reactors,
                actions: &mut self.actions,
                ports: &mut self.ports,
                modes: &mut self.modes,
                scopes: &mut self.scopes,
                reactions: &mut self.reactions,
                invocations: &mut self.invocations,
                events: &mut self.events,
                commands: &mut self.commands,
            },
        )
    }
}

use boomerang_runtime::{
    execution::driver::{BatchLane, LaneJournal},
    storage::BatchSlot,
};

/// Stages one invocation report in reusable growable storage.
pub(crate) struct LiveJournal(Vec<Option<Command>>);
impl LaneJournal for LiveJournal {
    fn supports(_: usize) -> bool {
        true
    }
    fn stage(&mut self, commands: &mut [Option<Command>], _: usize) -> Result<(), ExecutionError> {
        self.0.clear();
        self.0
            .try_reserve(commands.len())
            .map_err(|_| ExecutionError::Capacity {
                resource: "live invocation journal",
            })?;
        self.0.extend(commands.iter_mut().map(Option::take));
        Ok(())
    }
    fn report(&mut self) -> &mut [Option<Command>] {
        &mut self.0
    }
}

/// Pairs a batch slot with its private command journal.
type Lane = BatchLane<(), LiveJournal>;
/// Stores one reusable lane per batch slot.
pub(crate) struct LiveLanes(Vec<Lane>);
impl LiveLanes {
    /// Reserves initial command space for each lane before execution.
    pub(crate) fn new(width: usize, initial: usize) -> Result<Self, ExecutionError> {
        let error = |_| ExecutionError::Capacity {
            resource: "live batch staging",
        };
        let mut lanes = Vec::new();
        lanes.try_reserve_exact(width).map_err(error)?;
        for _ in 0..width {
            let mut commands = Vec::new();
            commands.try_reserve(initial).map_err(error)?;
            lanes.push(BatchLane::empty(LiveJournal(commands)));
        }
        Ok(Self(lanes))
    }
}
impl TableStorage<BatchSlot, Lane> for LiveLanes {
    fn view(&self) -> TinyMapRef<'_, BatchSlot, Lane> {
        TinyMapRef::from_slice(&self.0)
    }
    fn view_mut(&mut self) -> TinyMapMut<'_, BatchSlot, Lane> {
        TinyMapMut::from_slice(&mut self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use boomerang_runtime::sched::lifecycle::StopRequest;

    #[test]
    fn failed_reservation_preserves_the_committed_command() {
        let mut journal = Commands(VecDeque::new(), usize::MAX);
        assert!(journal.reserve_report(1, 1));
        assert!(journal.push(Command::Stop(StopRequest::Abort)).is_ok());
        // Force a deterministic allocation size error without exhausting host memory.
        assert!(!journal.reserve_report(usize::MAX - 1, 1));
        assert!(matches!(
            journal.pop(),
            Some(Command::Stop(StopRequest::Abort))
        ));
        assert!(journal.is_empty());
    }
}
