//! Append-only callback storage. Each reservation index is its issue position.
use super::*;
use crate::sched::{effects::DirectOutcome, lifecycle::StopRequest};
use core::cell::Cell;

/// Submission errors use static messages so fixed storage needs no allocator.
type Result<T = ()> = core::result::Result<T, &'static str>;

/// Backing for one worker's append-only submission view.
/// Implementations restore their storage before returning from either operation.
pub trait CommandSlots {
    /// The application's owned payload.
    type Value;
    /// Append a vacancy and return its stable index. Return None on allocation failure.
    fn reserve(&self) -> Option<usize>;
    /// Fill a previously reserved index exactly once.
    fn fill(&self, index: usize, command: StagedCommand<Self::Value>);
}

/// Runtime command authority for one callback. Conversion can submit nested commands.
pub struct Submission<'a, S> {
    /// Storage for the current invocation.
    slots: S,
    /// Number of additional commands the declared limit permits.
    remaining: Cell<usize>,
    /// Only this compiled transition can change the active mode.
    mode: Option<ModeEffectImage>,
    /// The owner retains this report if the callback unwinds.
    effect: &'a Cell<DirectOutcome>,
}

impl<'a, S: CommandSlots> Submission<'a, S> {
    /// Bind fresh storage to the declared limit and mode effect.
    pub fn new(
        slots: S,
        limit: usize,
        mode: Option<ModeEffectImage>,
        effect: &'a mut DirectOutcome,
    ) -> Self {
        *effect = DirectOutcome::None;
        Self {
            slots,
            remaining: Cell::new(limit),
            mode,
            effect: Cell::from_mut(effect),
        }
    }

    /// Record a direct effect independently of command acceptance.
    pub fn record_effect(&self, effect: DirectOutcome) {
        self.effect.set(effect);
    }

    /// Reserve an issue position before conversion can trigger a nested submission.
    fn append(&self, make: impl FnOnce() -> Result<StagedCommand<S::Value>>) -> Result {
        const FULL: &str = "command capacity exceeded";
        let remaining = self.remaining.get().checked_sub(1).ok_or(FULL)?;
        let index = self.slots.reserve().ok_or(FULL)?;
        self.remaining.set(remaining);
        // A failed conversion leaves a vacancy. Materialization rejects the whole batch.
        let command = make()?;
        self.slots.fill(index, command);
        Ok(())
    }

    /// Reserve a publication before taking ownership of its value.
    pub fn publish(&self, port: PortIndex, take: impl FnOnce() -> Result<S::Value>) -> Result {
        self.append(|| {
            Ok(StagedCommand::Port {
                port,
                value: take()?,
            })
        })
    }

    /// Reserve an action before taking ownership of its value.
    pub fn schedule(
        &self,
        action: ActionIndex,
        delay: Duration,
        take: impl FnOnce() -> Result<S::Value>,
    ) -> Result {
        self.append(|| {
            Ok(StagedCommand::Schedule {
                action,
                delay,
                value: take()?,
            })
        })
    }

    /// Validate the transition against the compiled mode effect.
    pub fn transition(&self, kind: TransitionKind) -> Result {
        let effect = self.mode.ok_or("missing mode effect")?;
        if effect.transition != kind {
            return Err("incompatible mode transition");
        }
        self.append(|| Ok(StagedCommand::Mode(effect)))
    }

    /// Record a graceful stop at the next issue position.
    pub fn stop(&self, delay: Duration) -> Result {
        self.append(|| Ok(StagedCommand::Stop(StopRequest::Graceful { delay })))
    }
}

/// Compact scalar storage. No output needs delayed collection.
pub struct FixedCommands<V, const N: usize> {
    /// Each reservation starts empty and receives at most one command.
    rows: [Option<StagedCommand<V>>; N],
    /// Length of the reserved prefix, including incomplete conversions.
    len: usize,
}

impl<V, const N: usize> Default for FixedCommands<V, N> {
    fn default() -> Self {
        Self {
            rows: [const { None }; N],
            len: 0,
        }
    }
}

impl<V, const N: usize> FixedCommands<V, N> {
    /// Discard any prior attempt, including vacancies left by failed conversions.
    pub fn writer<'a>(
        &'a mut self,
        mode: Option<ModeEffectImage>,
        effect: &'a mut DirectOutcome,
    ) -> Submission<'a, impl CommandSlots<Value = V> + 'a> {
        for row in &mut self.rows[..self.len] {
            *row = None;
        }
        self.len = 0;
        Submission::new(
            FixedSlots {
                rows: Cell::from_mut(self.rows.as_mut_slice()).as_slice_of_cells(),
                len: Cell::from_mut(&mut self.len),
            },
            N,
            mode,
            effect,
        )
    }

    /// Return the reservation prefix for exclusive materialization.
    pub fn commands(&mut self) -> &mut [Option<StagedCommand<V>>] {
        &mut self.rows[..self.len]
    }
}

/// The worker borrows the fixed array for one submission session.
struct FixedSlots<'a, V> {
    /// Slots in issue order. A failed conversion leaves its slot empty.
    rows: &'a [Cell<Option<StagedCommand<V>>>],
    /// Index for the next reservation.
    len: &'a Cell<usize>,
}

impl<V> CommandSlots for FixedSlots<'_, V> {
    type Value = V;
    fn reserve(&self) -> Option<usize> {
        let i = self.len.get();
        self.len.set(i + 1);
        Some(i)
    }
    fn fill(&self, index: usize, command: StagedCommand<V>) {
        self.rows[index].set(Some(command));
    }
}
