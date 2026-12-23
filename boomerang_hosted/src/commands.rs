//! Reusable provisional payload storage for one live callback lane.
use boomerang_runtime::execution::context::{CommandSlots, StagedCommand, Submission};
use boomerang_runtime::sched::effects::DirectOutcome;
use boomerang_runtime_types::image::ModeEffectImage;
use std::{cell::Cell, collections::TryReserveError};

/// A lane owns the allocation across invocations. Only the executing worker creates a view.
pub struct CommandRows<V>(Vec<Option<StagedCommand<V>>>);

impl<V> CommandRows<V> {
    /// Allocate the initial command capacity before the first invocation.
    pub fn new(initial: usize) -> Result<Self, TryReserveError> {
        let mut rows = Vec::new();
        rows.try_reserve(initial)?;
        Ok(Self(rows))
    }

    /// Discard all initialized payloads, including those after an incomplete reservation.
    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// Start a new invocation with the declared command ceiling.
    pub fn writer<'a>(
        &'a mut self,
        limit: usize,
        mode: Option<ModeEffectImage>,
        effect: &'a mut DirectOutcome,
    ) -> Submission<'a, impl CommandSlots<Value = V> + 'a> {
        self.clear();
        Submission::new(Rows(Cell::from_mut(&mut self.0)), limit, mode, effect)
    }

    /// Borrow the result exclusively after the worker returns.
    pub fn commands(&mut self) -> &mut [Option<StagedCommand<V>>] {
        &mut self.0
    }
}

/// Provides shared reservation and fill access within one callback.
struct Rows<'a, V>(&'a Cell<Vec<Option<StagedCommand<V>>>>);

impl<V> CommandSlots for Rows<'_, V> {
    type Value = V;

    #[inline(always)]
    fn reserve(&self) -> Option<usize> {
        // Move only the vector header. Restore it before conversion, even on allocation failure.
        let mut rows = self.0.take();
        let index = rows.len();
        let result = rows.try_reserve(1).ok().map(|()| {
            rows.push(None);
            index
        });
        self.0.set(rows);
        result
    }

    #[inline(always)]
    fn fill(&self, index: usize, command: StagedCommand<V>) {
        let mut rows = self.0.take();
        let slot = &mut rows[index];
        assert!(slot.is_none(), "command reservation already filled");
        *slot = Some(command);
        self.0.set(rows);
    }
}
