//! Prepare live callback resources for serial or parallel dispatch.
use super::{LocalError, PreparedLocal};
use crate::{LocalStorage, ParallelWorkers, PayloadRows, StorageLimits};
use boomerang_runtime::{
    error::ExecutionError,
    execution::{
        invocation::Command,
        setup::{BindingRegistry, Pacing},
    },
    storage::{scheduler::BorrowedSchedulerStorage, PayloadPool},
};
use boomerang_runtime_types::image::{BindingKind, BindingSlotIndex, LocalScheduleView};
use std::time::Duration;

/// Execution policy is independent of topology and factory configuration.
#[derive(Clone, Copy, Debug)]
pub struct RunOptions {
    /// Native runs wait for monotonic release. Logical runs fast-forward.
    pub pacing: Pacing,
    /// Inclusive application horizon relative to startup.
    pub timeout: Option<Duration>,
    /// Upper bound on simultaneous callbacks, including the single-worker case.
    pub workers: Option<std::num::NonZeroUsize>,
    /// Optional hard ceilings for variable resources.
    pub storage: StorageLimits,
}
impl Default for RunOptions {
    fn default() -> Self {
        Self {
            pacing: Pacing::Native,
            timeout: None,
            workers: None,
            storage: StorageLimits::default(),
        }
    }
}

/// Maps runtime binding slots to validated symbol categories.
struct Registry(Vec<BindingKind>);
impl BindingRegistry for Registry {
    fn kind(&self, slot: BindingSlotIndex) -> Option<BindingKind> {
        self.0.get(slot.as_u32() as usize).copied()
    }
}

/// Native resources reserved together before constructing typed reactor state.
#[doc(hidden)]
pub struct LocalResources<'i, 's, V> {
    /// Scheduler with a clock and storage borrowed from the execution owner.
    pub prepared: PreparedLocal<'i, BorrowedSchedulerStorage<'s>>,
    /// Command buffer for one invocation.
    pub commands: Vec<Option<Command>>,
    /// Pooled values for the same execution epoch.
    pub pool: PayloadPool<V, PayloadRows<V>>,
    /// Worker pool for the selected width.
    pub workers: ParallelWorkers,
    /// Number of callback lanes to allocate.
    pub width: usize,
}

impl LocalStorage {
    /// Reserve all native execution resources before invoking the first factory.
    pub fn prepare<'i, V, E: From<ExecutionError> + From<LocalError>>(
        &mut self,
        image: LocalScheduleView<'i>,
        kinds: Vec<BindingKind>,
        options: RunOptions,
        payload_slots: u32,
    ) -> Result<LocalResources<'i, '_, V>, E> {
        let mut commands = Vec::new();
        let capacities = &image.local().capacities;
        commands
            .try_reserve(capacities.commands_per_invocation as usize)
            .map_err(|_| ExecutionError::Capacity {
                resource: "live callback commands",
            })?;
        let rows = self.bind(&image)?;
        let width =
            ParallelWorkers::local_width(capacities.active_invocations as usize, options.workers);
        let prepared = PreparedLocal::with_width(
            image,
            &Registry(kinds),
            options.pacing,
            options.timeout,
            rows,
            width,
        )?;
        let pool = PayloadPool::new(
            prepared.epoch(),
            PayloadRows::new(payload_slots as usize, options.storage.payloads)?,
        )?;
        let workers = ParallelWorkers::new(width)?;
        Ok(LocalResources {
            prepared,
            commands,
            pool,
            workers,
            width,
        })
    }
}
