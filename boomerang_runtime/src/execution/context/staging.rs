//! Keep actions in issue order. Sort only when a final output precedes an earlier append.
use super::{OutputSlot, StagedCommand};
use crate::{
    error::ExecutionError,
    execution::invocation::{Command, CommandEffect},
    storage::{
        CurrentPortDestination, CurrentPortPublished, PayloadHandle, PayloadPool, PayloadSlot,
        Slot, TableStorage,
    },
};
use boomerang_runtime_types::image::PortIndex;
use core::cell::Cell;

/// One owned output and its invocation issue position, or an unused fixed slot.
type StagedSlot<V> = Option<(u64, StagedCommand<V>)>;

/// Fixed storage for one callback. All command types share one issue counter.
/// The driver collects each output at the position of its last write.
pub struct Staging<V, const N: usize> {
    /// The occupied prefix contains owned values in append order.
    slots: [StagedSlot<V>; N],
    /// Number of occupied entries.
    len: usize,
    /// Final port collection appended an earlier issue position.
    needs_sort: bool,
    /// Next issue position, accessed only through an exclusive journal borrow.
    order: u64,
}

impl<V, const N: usize> Default for Staging<V, N> {
    /// Create empty fixed slots without allocation.
    fn default() -> Self {
        Self {
            slots: core::array::from_fn(|_| None),
            len: 0,
            needs_sort: false,
            order: 0,
        }
    }
}

impl<V, const N: usize> Staging<V, N> {
    /// Stage a value at an explicit port position or the next action/mode position.
    pub fn push(
        &mut self,
        command: StagedCommand<V>,
        position: Option<u64>,
    ) -> Result<(), StagedCommand<V>> {
        if self.is_full() {
            return Err(command);
        }
        let position = position.unwrap_or_else(|| self.next_order());
        self.append(command, position);
        Ok(())
    }
    /// Moves a final output into issue-ordered staging. Capacity rejection returns the concrete value.
    #[inline(always)]
    pub fn collect_output<T>(
        &mut self,
        port: PortIndex,
        output: &mut OutputSlot<T>,
        encode: impl FnOnce(T) -> V,
    ) -> Result<(), T> {
        let Some((position, value)) = output.take() else {
            return Ok(());
        };
        if self.is_full() {
            return Err(value);
        }
        self.append(
            StagedCommand::Port {
                port,
                value: encode(value),
            },
            position,
        );
        Ok(())
    }

    /// Return true if no command awaits publication.
    pub(crate) fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Detaches the first authored output when the remaining commands fit in staging.
    pub(crate) fn take_leading_output<T>(&mut self, output: &mut OutputSlot<T>) -> Option<T> {
        if self.is_full() || output.value.is_none() {
            return None;
        }
        if self.len != 0 {
            self.sort();
            let (first, _) = self.slots[0].as_ref()?;
            if output.written >= *first || self.port_writes().next().is_some() {
                return None;
            }
        } else {
            self.order = 0;
        }
        output.take().map(|(_, value)| value)
    }

    /// Order final port publications once and move each command exactly once.
    ///
    /// Action and mode commands already occupy issue order.
    /// Port collection can require one allocation-free sort of the occupied prefix.
    /// Dropping the iterator destroys every unconsumed owned value.
    pub fn into_commands(mut self) -> impl Iterator<Item = StagedCommand<V>> {
        self.sort();
        self.slots
            .into_iter()
            .take(self.len)
            .map(|entry| entry.expect("occupied journal prefix").1)
    }

    /// Returns the port when the complete staged result contains exactly one port write.
    pub(in crate::execution) fn single_port(&self) -> Option<PortIndex> {
        match &self.slots[..self.len] {
            [Some((_, StagedCommand::Port { port, .. }))] => Some(*port),
            _ => None,
        }
    }

    /// Reads effects in authored order while the result still owns its typed values.
    pub fn effects(&mut self) -> impl ExactSizeIterator<Item = CommandEffect> + '_ {
        self.sort();
        self.slots[..self.len].iter().map(|slot| {
            match &slot.as_ref().expect("occupied journal prefix").1 {
                #[cfg(feature = "replay")]
                StagedCommand::WakeAt { action, tag } => CommandEffect::WakeAt {
                    action: *action,
                    tag: *tag,
                },
                StagedCommand::Stop(request) => CommandEffect::Stop(*request),
                StagedCommand::Schedule { action, delay, .. } => CommandEffect::Schedule {
                    action: *action,
                    delay: *delay,
                },
                StagedCommand::Port { port, .. } => CommandEffect::SetPort(*port),
                StagedCommand::Mode(effect) => CommandEffect::Mode(*effect),
            }
        })
    }

    /// Takes one validated slot using the machine journal's remaining length.
    ///
    /// The machine consumes exactly one slot per request. The final request resets staging.
    pub fn take_planned(&mut self, remaining: usize) -> Option<StagedCommand<V>> {
        if remaining == 0 {
            return None;
        }
        let index = self.len.checked_sub(remaining)?;
        let (_, command) = self.slots.get_mut(index)?.take()?;
        if remaining == 1 {
            self.len = 0;
            self.order = 0;
        }
        Some(command)
    }

    /// Iterates port destinations while the result still owns all staged commands.
    fn port_writes(&self) -> impl Iterator<Item = PortIndex> + '_ {
        self.slots[..self.len]
            .iter()
            .filter_map(|entry| match &entry.as_ref()?.1 {
                StagedCommand::Port { port, .. } => Some(*port),
                _ => None,
            })
    }

    /// Counts the concrete payloads that still belong to this result.
    pub(in crate::execution) fn payload_count(&self) -> usize {
        self.slots[..self.len]
            .iter()
            .filter(|slot| {
                matches!(
                    slot,
                    Some((
                        _,
                        StagedCommand::Port { .. } | StagedCommand::Schedule { .. }
                    ))
                )
            })
            .count()
    }

    /// Drain the occupied prefix without moving the fixed array into another owner.
    ///
    /// Dropping the iterator destroys its remaining values before the journal can receive another command.
    pub fn drain(&mut self) -> impl Iterator<Item = StagedCommand<V>> + '_ {
        self.sort();
        let len = core::mem::take(&mut self.len);
        self.order = 0;
        CommandDrain {
            entries: self.slots[..len].iter_mut(),
        }
    }

    /// Issue one invocation-local position through exclusive access.
    pub(super) fn next_order(&mut self) -> u64 {
        self.view().next_order()
    }
    /// Restore issue order once after final port collection.
    fn sort(&mut self) {
        if self.needs_sort {
            self.slots[..self.len]
                .sort_unstable_by_key(|entry| entry.as_ref().expect("occupied journal prefix").0);
            self.needs_sort = false;
        }
    }
    /// Return whether the callback has exhausted its fixed capacity.
    pub(super) fn is_full(&self) -> bool {
        self.len == N
    }

    /// Append after the caller checks capacity, without searching occupied slots.
    pub(super) fn append(&mut self, command: StagedCommand<V>, position: u64) {
        if self.len != 0 {
            self.needs_sort |= self.slots[self.len - 1]
                .as_ref()
                .expect("occupied journal prefix")
                .0
                > position;
        }
        self.view().append(command, position);
    }

    /// Borrow the storage fields separately for one callback.
    pub(super) fn view(&mut self) -> JournalView<'_, V> {
        JournalView {
            slots: Cell::from_mut(self.slots.as_mut_slice()).as_slice_of_cells(),
            len: Cell::from_mut(&mut self.len),
            order: Cell::from_mut(&mut self.order),
        }
    }

    /// Validate a single port write and check its backing capacity and generation.
    pub fn validate_single_port<T, B: TableStorage<PayloadSlot, Slot<T>>, R>(
        &self,
        pool: &PayloadPool<T, B>,
        available: impl Fn(PortIndex, usize) -> Option<bool>,
        validate: impl FnOnce(PortIndex) -> Result<R, ExecutionError>,
    ) -> Result<Option<R>, ExecutionError> {
        let Some(port) = self.single_port() else {
            return Ok(None);
        };
        let receipt = validate(port)?;
        check_capacity(pool, 1)?;
        check_generations(available, port, 1)?;
        Ok(Some(receipt))
    }

    /// Check capacity and per-port generations before the machine accepts a retained result.
    pub fn validate_retained<T, B: TableStorage<PayloadSlot, Slot<T>>>(
        &self,
        pool: &PayloadPool<T, B>,
        available: impl Fn(PortIndex, usize) -> Option<bool>,
    ) -> Result<(), ExecutionError> {
        let count = self.payload_count();
        check_capacity(pool, count)?;
        for port in self.port_writes() {
            if available(port, count) != Some(true) {
                let writes = self
                    .port_writes()
                    .filter(|&written| written == port)
                    .count();
                check_generations(&available, port, writes)?;
            }
        }
        Ok(())
    }

    /// Move one accepted command into its backing. Later commands retain their values across work quotas.
    pub fn publish_command(
        &mut self,
        remaining: usize,
        store: impl FnOnce(Option<PortIndex>, V) -> Result<PayloadHandle, V>,
        mut reject: impl FnMut(ExecutionError),
    ) -> Result<Command, ExecutionError> {
        self.take_planned(remaining)
            .ok_or(ExecutionError::Invocation)?
            .materialize(|port, value| {
                store(port, value)
                    .map_err(|value| reject_owned((ExecutionError::Invocation, value), &mut reject))
            })
    }

    /// Transfer the next accepted port value to its typed destination.
    pub fn publish_port(
        &mut self,
        remaining: usize,
        destination: CurrentPortDestination<'_>,
        install: impl FnOnce(
            CurrentPortDestination<'_>,
            V,
        ) -> Result<CurrentPortPublished, (ExecutionError, V)>,
        mut reject: impl FnMut(ExecutionError),
    ) -> Result<CurrentPortPublished, ExecutionError> {
        match self.take_planned(remaining) {
            Some(StagedCommand::Port { port, value }) if port == destination.port() => {
                install(destination, value).map_err(|failure| reject_owned(failure, &mut reject))
            }
            other => Err(reject_owned(
                (ExecutionError::Invocation, other),
                &mut reject,
            )),
        }
    }

    /// Destroy one canceled command at the machine's publication cursor.
    pub fn discard_command(&mut self, remaining: usize) -> Result<(), ExecutionError> {
        self.take_planned(remaining)
            .map(drop)
            .ok_or(ExecutionError::Invocation)
    }

    /// Convert payloads and emit commands in authored order. Report rejection before destruction.
    pub fn materialize_into<T, B: TableStorage<PayloadSlot, Slot<T>>>(
        &mut self,
        pool: &mut PayloadPool<T, B>,
        mut own: impl FnMut(V) -> Result<T, (ExecutionError, V)>,
        mut emit: impl FnMut(Command) -> Result<(), Command>,
        mut reject: impl FnMut(ExecutionError),
    ) -> Result<(), ExecutionError> {
        // Each command owns at most one payload. Count them only if space is tight.
        if !pool.has_capacity(self.len) && !pool.has_capacity(self.payload_count()) {
            let error = ExecutionError::Invocation;
            reject(error);
            return Err(error);
        }
        for staged in self.drain() {
            let command = staged.materialize(|_, value| {
                let value = own(value).map_err(|(_, value)| {
                    reject_owned((ExecutionError::Invocation, value), &mut reject)
                })?;
                pool.insert(value).map_err(|(_, value)| {
                    reject_owned((ExecutionError::Invocation, value), &mut reject)
                })
            })?;
            if let Err(command) = emit(command) {
                reject(ExecutionError::Invocation);
                match command {
                    Command::SetPort { payload, .. }
                    | Command::Schedule {
                        payload: Some(payload),
                        ..
                    } => drop(pool.take(payload)),
                    _ => {}
                }
                return Err(ExecutionError::Invocation);
            }
        }
        Ok(())
    }
}

/// Exclusive iteration over the initialized command prefix.
struct CommandDrain<'a, V> {
    /// Remaining occupied entries, emptied before their ownership leaves the iterator.
    entries: core::slice::IterMut<'a, StagedSlot<V>>,
}

impl<V> Iterator for CommandDrain<'_, V> {
    type Item = StagedCommand<V>;

    /// Move one owned command without scanning unused slots.
    fn next(&mut self) -> Option<Self::Item> {
        self.entries
            .next()
            .map(|entry| entry.take().expect("occupied journal prefix").1)
    }
}

impl<V> Drop for CommandDrain<'_, V> {
    /// Release every unconsumed command outside machine mutation.
    fn drop(&mut self) {
        for entry in self.entries.by_ref() {
            drop(entry.take());
        }
    }
}

/// A worker borrows these cells until the callback returns.
pub(super) struct JournalView<'a, V> {
    /// Each append fills the next empty slot.
    slots: &'a [Cell<StagedSlot<V>>],
    /// Number of slots that contain commands.
    len: &'a Cell<usize>,
    /// Next position for a command or output write.
    order: &'a Cell<u64>,
}

impl<V> JournalView<'_, V> {
    /// Check the fixed bound before an operation takes ownership.
    pub(super) fn is_full(&self) -> bool {
        self.len.get() == self.slots.len()
    }

    /// Assign the next issue position before the operation changes any value.
    pub(super) fn next_order(&self) -> u64 {
        let current = self.order.get();
        self.order.set(
            current
                .checked_add(1)
                .expect("callback command order exhausted"),
        );
        current
    }

    /// Fill the next slot after the caller checks capacity.
    pub(super) fn append(&self, command: StagedCommand<V>, position: u64) {
        let i = self.len.get();
        self.slots[i].set(Some((position, command)));
        self.len.set(i + 1);
    }
}

/// Report the failure before the rejected value drops.
fn reject_owned<V>(
    (error, _value): (ExecutionError, V),
    reject: &mut impl FnMut(ExecutionError),
) -> ExecutionError {
    reject(error);
    error
}

/// Check that the pool can store all values in this result.
fn check_capacity<T, B: TableStorage<PayloadSlot, Slot<T>>>(
    pool: &PayloadPool<T, B>,
    count: usize,
) -> Result<(), ExecutionError> {
    pool.has_capacity(count)
        .then_some(())
        .ok_or(ExecutionError::Invocation)
}

/// Check the generation budget for the specified port.
fn check_generations(
    available: impl Fn(PortIndex, usize) -> Option<bool>,
    port: PortIndex,
    count: usize,
) -> Result<(), ExecutionError> {
    match available(port, count) {
        Some(true) => Ok(()),
        Some(false) => Err(ExecutionError::GenerationExhausted),
        None => Err(ExecutionError::Invocation),
    }
}
