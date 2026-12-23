//! Fixed storage domains and execution-scoped payload ownership.
//!
//! Compiled topology gives each reactor, action, port, scope, and reaction a typed dense key.
//! [`TableStorage`] exposes stable complete domains over inline arrays or caller-owned backing storage.
//! The logical row count remains fixed after construction; spare backing capacity adds no domain members.
//! The [`scheduler`] module combines these tables with bounded event and command storage.
//!
//! Bindings own pooled payloads and typed [`CurrentPorts`] values outside scheduler event records.
//! A move-only [`PayloadHandle`] transfers the obligation to retain or release a value.
//! Insertion creates that obligation; successful admission or command transfer gives it to the machine.
//! A machine release transition returns the handle to the binding for destruction.
//! Dropping the handle alone does not remove or destroy its pool value.
//!
//! [`Handle`] is a copyable identity for generational records, not a payload ownership token.
//! Pool access validates its execution epoch, typed slot, and generation before accessing a value.
//! Retired generations never wrap into a reusable identity.
//!
//! A payload can be a reactor action value or a published port value without the scheduler knowing its concrete Rust type.
//! Typed model indices identify destinations; generational handles identify concrete values in binding-owned pools.
//! This lets the same scheduler bookkeeping operate over different reactor payload types without boxed application objects.

use crate::{error::ExecutionError, time::ExecutionEpoch};
use boomerang_runtime_types::image::PortIndex;
use core::marker::PhantomData;
use tinymap::{
    BorrowedStorage, InlineStorage, Key, SealedTinyMap, TinyMapBuilder, TinyMapMut, TinyMapRef,
};

#[cfg(test)]
mod test;

mod lease;
pub use lease::{
    LeaseArena, LeaseBacking, LeaseGate, LeaseOwner, LeasePool, LeasePoolFactory, LeaseState,
    LeaseStorage, PayloadLease, RetainedLease,
};

tinymap::key_type!(
    /// Dense slot in the concrete payload ownership pool.
    pub PayloadSlot
);
tinymap::key_type!(
    /// Dense slot for a native reservation or accepted input.
    pub AdmissionSlot
);
tinymap::key_type!(
    /// Dense slot for a deferred external-operation record.
    pub OperationSlot
);

tinymap::key_type!(
    /// Dense lane in one machine's bounded active-invocation backing.
    pub BatchSlot
);

/// A sealed dense domain shared by scheduler operations.
///
/// Both views expose the same rows with the same stable key domain and cardinality.
/// An implementation changes row values through mutable access but never changes which keys exist during execution.
pub trait TableStorage<K: Key, V> {
    /// Append default rows without changing existing indices or values.
    /// Fixed tables reject growth.
    fn try_extend(&mut self, _additional: usize) -> bool
    where
        V: Default,
    {
        false
    }
    /// Returns immutable rows.
    fn view(&self) -> TinyMapRef<'_, K, V>;
    /// Returns mutable rows without changing the domain.
    fn view_mut(&mut self) -> TinyMapMut<'_, K, V>;
}

/// A sealed dense table whose values reside in a fixed inline array.
///
/// `N` bounds backing capacity; the table's initialized length determines its actual typed domain.
pub type InlineTable<K, V, const N: usize> = SealedTinyMap<K, V, InlineStorage<V, N>>;

/// A sealed dense table that borrows caller-owned value backing for its lifetime.
///
/// The initialized domain owns its values while the caller retains the underlying memory.
/// Dropping the borrowed storage drops initialized values without deallocating caller memory.
pub type BorrowedTable<'a, K, V> = SealedTinyMap<K, V, BorrowedStorage<'a, V>>;

impl<K: Key, V, const N: usize> TableStorage<K, V> for [V; N] {
    fn view(&self) -> TinyMapRef<'_, K, V> {
        TinyMapRef::from_slice(self)
    }

    fn view_mut(&mut self) -> TinyMapMut<'_, K, V> {
        TinyMapMut::from_slice(self)
    }
}

impl<K: Key, V, const N: usize> TableStorage<K, V> for InlineTable<K, V, N> {
    /// Borrows the complete typed domain without changing its cardinality.
    fn view(&self) -> TinyMapRef<'_, K, V> {
        self.as_ref()
    }
    /// Borrows mutable rows while preserving the sealed typed domain.
    fn view_mut(&mut self) -> TinyMapMut<'_, K, V> {
        self.as_mut()
    }
}

impl<K: Key, V> TableStorage<K, V> for BorrowedTable<'_, K, V> {
    /// Borrows the complete typed domain without changing its cardinality.
    fn view(&self) -> TinyMapRef<'_, K, V> {
        self.as_ref()
    }
    /// Borrows mutable rows while preserving the sealed typed domain.
    fn view_mut(&mut self) -> TinyMapMut<'_, K, V> {
        self.as_mut()
    }
}

/// Initializes and seals exactly `len` typed rows before execution.
///
/// `len` must fit both the backing capacity `N` and the key representation.
/// The initializer runs once per domain member; spare array capacity adds no additional keys.
pub fn inline_table<K: Key, V, const N: usize>(
    len: usize,
    mut init: impl FnMut(K) -> V,
) -> Result<InlineTable<K, V, N>, ExecutionError> {
    if len > N || len > K::MAX_LEN {
        return Err(ExecutionError::Capacity {
            resource: "dense domain",
        });
    }
    let mut builder = TinyMapBuilder::inline();
    for n in 0..len {
        builder
            .try_insert(init(K::from(n)))
            .map_err(|_| ExecutionError::Capacity {
                resource: "dense domain",
            })?;
    }
    Ok(builder.seal())
}

/// Initializes a prefix of caller-owned backing and seals that typed domain.
///
/// The backing can exceed `len`; only initialized rows become domain members.
/// The returned table keeps the memory borrow and owns the initialized values until it is dropped.
pub fn borrowed_table<K: Key, V>(
    backing: BorrowedStorage<'_, V>,
    len: usize,
    mut init: impl FnMut(K) -> V,
) -> Result<BorrowedTable<'_, K, V>, ExecutionError> {
    let mut builder = TinyMapBuilder::borrowed(backing);
    if len > builder.capacity() || len > K::MAX_LEN {
        return Err(ExecutionError::Capacity {
            resource: "dense domain",
        });
    }
    for n in 0..len {
        builder
            .try_insert(init(K::from(n)))
            .map_err(|_| ExecutionError::Capacity {
                resource: "dense domain",
            })?;
    }
    Ok(builder.seal())
}

/// A value slot reused by the execution-scoped generic pool.
///
/// Each successful insertion advances its generation before issuing an identity.
/// A slot with an exhausted generation remains retired even after its previous value is removed.
pub struct Slot<T> {
    /// Number of completed readers of the current delayed publication.
    released: u32,
    /// Reuse generation that remains retired after exhaustion.
    generation: u64,
    /// Owned value, or an unused slot.
    value: Option<T>,
}

impl<T> Slot<T> {
    /// Replacing an occupied current-tag slot keeps its existing capacity charge.
    #[inline]
    fn replace_current(&mut self, available: &mut usize, value: T) -> Result<(u64, Option<T>), T> {
        let Some(generation) = self.generation.checked_add(1) else {
            return Err(value);
        };
        if *available == 0 {
            return Err(value);
        }
        *available -= usize::from(self.value.is_none());
        self.generation = generation;
        Ok((generation, self.value.replace(value)))
    }
}

impl<T> Default for Slot<T> {
    /// Creates an unused value slot at generation zero.
    fn default() -> Self {
        Self {
            released: 0,
            generation: 0,
            value: None,
        }
    }
}

/// A copyable reference to one generation of a typed pool slot.
///
/// The pool checks the epoch and generation on every access.
/// Copying this identity creates no second value; it differs from a move-only payload ownership handle.
#[derive(Debug, PartialEq, Eq)]
pub struct Handle<K> {
    /// Execution timeline that owns the referenced slot.
    pub(crate) epoch: ExecutionEpoch,
    /// Typed slot identity within the corresponding dense domain.
    pub(crate) slot: K,
    /// Reuse generation checked before access.
    pub(crate) generation: u64,
}

impl<K: Copy> Copy for Handle<K> {}

impl<K: Copy> Clone for Handle<K> {
    /// Copies the typed generational identity without transferring payload ownership.
    fn clone(&self) -> Self {
        *self
    }
}

/// A move-only obligation to retain or release one binding-owned value.
///
/// Successful input or command publication transfers this handle to scheduler state.
/// A later machine release transition returns it to the binding for pooled or direct slot cleanup.
/// Dropping the handle alone leaves the value in its pool and does not satisfy the release obligation.
#[derive(Debug, PartialEq, Eq)]
pub struct PayloadHandle(Handle<PayloadLocation>);

/// Storage and release strategy for one payload handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PayloadLocation {
    /// Pool slot with a single owner.
    Pool(PayloadSlot),
    /// Pool slot and number of additional releases for fan-out.
    Shared(PayloadSlot, u32),
    /// Dedicated typed slot for a port at the current tag.
    CurrentPort(PortIndex),
}

impl PayloadHandle {
    /// Returns the execution that owns this value.
    pub fn epoch(&self) -> ExecutionEpoch {
        self.0.epoch
    }

    /// Identifies the binding's dedicated current-tag port slot.
    pub fn current_port(&self) -> Option<PortIndex> {
        match self.0.slot {
            PayloadLocation::CurrentPort(port) => Some(port),
            PayloadLocation::Pool(_) | PayloadLocation::Shared(..) => None,
        }
    }

    /// Split a pooled publication into one current value and one release per queued edge.
    pub(crate) fn split(
        &mut self,
        extra: u32,
    ) -> Result<impl Iterator<Item = Self>, ExecutionError> {
        let PayloadLocation::Pool(slot) = self.0.slot else {
            return Err(ExecutionError::StaleIdentity);
        };
        self.0.slot = PayloadLocation::Shared(slot, extra);
        let handle = self.0;
        Ok((0..extra).map(move |_| Self(handle)))
    }

    /// Extracts the pool identity and rejects direct port handles.
    fn pooled(&self) -> Result<Handle<PayloadSlot>, ExecutionError> {
        let (PayloadLocation::Pool(slot) | PayloadLocation::Shared(slot, _)) = self.0.slot else {
            return Err(ExecutionError::StaleIdentity);
        };
        Ok(Handle {
            epoch: self.0.epoch,
            slot,
            generation: self.0.generation,
        })
    }
}

/// Concrete payload backing with one shared capacity for pooled and current-tag values.
pub struct PayloadPool<T, B: TableStorage<PayloadSlot, Slot<T>>> {
    /// Epoch-bound storage for pooled values.
    pool: Pool<PayloadSlot, T, B>,
    /// Remaining capacity shared by pooled values and direct port slots.
    available: usize,
}

impl<T, B: TableStorage<PayloadSlot, Slot<T>>> PayloadPool<T, B> {
    /// Creates a pool with a sealed, complete payload-slot domain.
    pub fn new(epoch: ExecutionEpoch, slots: B) -> Result<Self, ExecutionError> {
        let available = slots
            .view()
            .values()
            .filter(|row| row.generation < u64::MAX)
            .count();
        Ok(Self {
            pool: Pool::new(epoch, slots)?,
            available,
        })
    }

    /// Returns the execution epoch of this binding's backing.
    pub fn epoch(&self) -> ExecutionEpoch {
        self.pool.epoch
    }

    /// Stores one binding value and returns its ownership handle.
    pub fn insert(&mut self, value: T) -> Result<PayloadHandle, (ExecutionError, T)> {
        if !self.has_capacity(1) {
            let retired = self
                .pool
                .slots
                .view()
                .values()
                .any(|s| s.value.is_none() && s.generation == u64::MAX);
            let cause = if retired {
                ExecutionError::GenerationExhausted
            } else {
                ExecutionError::Capacity { resource: "pool" }
            };
            return Err((cause, value));
        }
        let id = self.pool.insert(value)?;
        self.available -= 1;
        Ok(PayloadHandle(Handle {
            epoch: id.epoch,
            slot: PayloadLocation::Pool(id.slot),
            generation: id.generation,
        }))
    }

    /// Reserve empty slots before publication. Exclusive access excludes borrowed inputs.
    pub fn reserve_payloads(&mut self, count: usize) -> bool {
        let extra = count.saturating_sub(self.available);
        if extra == 0 {
            return true;
        }
        if !self.pool.slots.try_extend(extra) {
            return false;
        }
        self.available += extra;
        true
    }

    /// Checks capacity for the complete result, including replacements that still occupy their old slots.
    pub fn has_capacity(&self, additional: usize) -> bool {
        additional <= self.available
    }

    /// Borrows the pooled value named by this identity.
    pub fn get(&self, id: &PayloadHandle) -> Result<&T, ExecutionError> {
        self.pool.get(id.pooled()?)
    }

    /// Borrows a present callback input and checks its concrete payload variant.
    #[inline]
    pub fn input<'a, V>(
        &'a self,
        handle: Option<&PayloadHandle>,
        project: impl FnOnce(&'a T) -> Option<&'a V>,
    ) -> Result<Option<&'a V>, ExecutionError> {
        handle
            .map(|handle| project(self.get(handle)?).ok_or(ExecutionError::Invocation))
            .transpose()
    }

    /// Resolves a port input from the current-tag table or its checked payload identity.
    #[inline]
    pub fn port_input<'a, 'h, const DIRECT: bool, V, const FIRST: u32, const N: usize>(
        &'a self,
        table: Option<&'a CurrentPorts<V, FIRST, N>>,
        port: PortIndex,
        handle: impl FnOnce() -> Option<&'h PayloadHandle>,
        project: impl FnOnce(&'a T) -> Option<&'a V>,
    ) -> Result<Option<&'a V>, ExecutionError> {
        if DIRECT {
            return Ok(table.ok_or(ExecutionError::Invocation)?.value(port));
        }
        let handle = handle();
        if let Some(identity) = handle.filter(|id| id.current_port().is_some()) {
            return self
                .get_current_port(table.ok_or(ExecutionError::Invocation)?, port, identity)
                .map(Some)
                .ok_or(ExecutionError::StaleIdentity);
        }
        self.input(handle, project)
    }

    /// Release a current or delayed publication. The final reader drops its value.
    pub fn release(&mut self, id: PayloadHandle) -> Result<(), ExecutionError> {
        if let PayloadLocation::Shared(_, extra) = id.0.slot {
            let key = id.pooled()?;
            self.pool.get(key)?;
            let row = &mut self.pool.slots.view_mut()[key.slot];
            if row.released < extra {
                row.released += 1;
                return Ok(());
            }
            row.released = 0;
            self.pool.take(key)?;
            self.available += usize::from(key.generation < u64::MAX);
            return Ok(());
        }
        self.take(id).map(drop)
    }

    /// Consumes a returned pooled identity and removes its concrete value.
    pub fn take(&mut self, id: PayloadHandle) -> Result<T, ExecutionError> {
        if matches!(id.0.slot, PayloadLocation::Shared(..)) {
            return Err(ExecutionError::StaleIdentity);
        }
        let id = id.pooled()?;
        let value = self.pool.take(id)?;
        self.available += usize::from(id.generation < u64::MAX);
        Ok(value)
    }

    /// Installs a typed current-tag value. The caller retains the value on capacity or generation exhaustion.
    pub fn set_current_port<V, const FIRST: u32, const N: usize>(
        &mut self,
        ports: &mut CurrentPorts<V, FIRST, N>,
        port: PortIndex,
        value: V,
    ) -> Result<PayloadHandle, V> {
        let Some(slot) = ports.slot_mut(port) else {
            return Err(value);
        };
        let (generation, prior) = slot.replace_current(&mut self.available, value)?;
        drop(prior);
        Ok(PayloadHandle(Handle {
            epoch: self.pool.epoch,
            slot: PayloadLocation::CurrentPort(port),
            generation,
        }))
    }

    /// Borrows the matching current-tag value after checking its epoch, port, and generation.
    fn get_current_port<'a, V, const FIRST: u32, const N: usize>(
        &self,
        ports: &'a CurrentPorts<V, FIRST, N>,
        port: PortIndex,
        id: &PayloadHandle,
    ) -> Option<&'a V> {
        let slot = ports.slot(port)?;
        if id.epoch() == self.pool.epoch
            && id.current_port() == Some(port)
            && id.0.generation == slot.generation
        {
            slot.value.as_ref()
        } else {
            None
        }
    }

    /// Releases the matching current-tag value and returns one unit of shared payload capacity.
    pub fn take_current_port<V, const FIRST: u32, const N: usize>(
        &mut self,
        ports: &mut CurrentPorts<V, FIRST, N>,
        id: PayloadHandle,
    ) -> Result<V, ExecutionError> {
        let port = id.current_port().ok_or(ExecutionError::StaleIdentity)?;
        let slot = ports.slot_mut(port).ok_or(ExecutionError::StaleIdentity)?;
        if id.epoch() != self.pool.epoch || id.0.generation != slot.generation {
            return Err(ExecutionError::StaleIdentity);
        }
        let value = slot.value.take().ok_or(ExecutionError::StaleIdentity)?;
        self.available += 1;
        Ok(value)
    }
}

/// Exclusive permission to install an accepted result into one machine port row.
pub struct CurrentPortDestination<'a> {
    /// Execution that owns the destination.
    epoch: ExecutionEpoch,
    /// Canonical index of the accepted output.
    port: PortIndex,
    /// Machine handle for the current port value.
    row: &'a mut Option<PayloadHandle>,
    /// Pending cleanup of a displaced pooled handle.
    release: &'a mut Option<PayloadHandle>,
}

/// Proof that a typed port publication updated the corresponding machine row.
pub struct CurrentPortPublished {
    /// Whether installation dropped a previous direct value.
    replaced: bool,
}

impl CurrentPortPublished {
    /// Reports whether publication ran the previous value's destructor.
    pub(crate) fn destroyed_value(&self) -> bool {
        self.replaced
    }
}

impl<'a> CurrentPortDestination<'a> {
    /// Binds a port row and its release slot to one execution epoch.
    pub(crate) fn new(
        epoch: ExecutionEpoch,
        port: PortIndex,
        row: &'a mut Option<PayloadHandle>,
        release: &'a mut Option<PayloadHandle>,
    ) -> Self {
        Self {
            epoch,
            port,
            row,
            release,
        }
    }

    /// Returns the exact destination specified by the accepted result.
    pub fn port(&self) -> PortIndex {
        self.port
    }

    /// Installs a concrete value and records its ownership directly in the machine row.
    ///
    /// Rejection returns the original value. A matching prior value is destroyed after
    /// the installation. A prior pooled handle remains a machine release obligation.
    #[inline]
    pub fn install<
        T,
        B: TableStorage<PayloadSlot, Slot<T>>,
        V,
        const FIRST: u32,
        const N: usize,
    >(
        self,
        pool: &mut PayloadPool<T, B>,
        ports: &mut CurrentPorts<V, FIRST, N>,
        value: V,
    ) -> Result<CurrentPortPublished, (ExecutionError, V)> {
        match PreparedPortWrite::new(pool, ports, self.epoch, self.port, self.row.as_ref()) {
            Ok(write) => Ok(write.install(self, value)),
            Err(error) => Err((error, value)),
        }
    }
}

/// A checked slot borrow and the capacity to install its next generation.
pub(crate) struct PreparedPortWrite<'a, V> {
    /// Typed slot that passed the identity checks.
    slot: &'a mut Slot<V>,
    /// Shared capacity counter charged when the slot was empty.
    available: &'a mut usize,
    /// Next checked generation for the installed handle.
    generation: u64,
}

impl<'a, V> PreparedPortWrite<'a, V> {
    /// Checks the previous handle, available capacity and next generation before installation.
    pub(crate) fn new<
        T,
        B: TableStorage<PayloadSlot, Slot<T>>,
        const FIRST: u32,
        const N: usize,
    >(
        pool: &'a mut PayloadPool<T, B>,
        ports: &'a mut CurrentPorts<V, FIRST, N>,
        epoch: ExecutionEpoch,
        port: PortIndex,
        previous: Option<&PayloadHandle>,
    ) -> Result<Self, ExecutionError> {
        let slot = ports.slot_mut(port).ok_or(ExecutionError::StaleIdentity)?;
        let prior_direct = previous.filter(|id| id.current_port().is_some());
        if pool.epoch() != epoch
            || slot.value.is_some() != prior_direct.is_some()
            || prior_direct.is_some_and(|id| {
                id.current_port() != Some(port)
                    || id.epoch() != epoch
                    || id.0.generation != slot.generation
            })
        {
            return Err(ExecutionError::StaleIdentity);
        }
        if pool.available == 0 {
            return Err(ExecutionError::Invocation);
        }
        let generation = slot
            .generation
            .checked_add(1)
            .ok_or(ExecutionError::GenerationExhausted)?;
        Ok(Self {
            slot,
            available: &mut pool.available,
            generation,
        })
    }

    /// Installs the checked value before releasing the previous owner.
    #[inline]
    pub(crate) fn install(
        self,
        destination: CurrentPortDestination<'_>,
        value: V,
    ) -> CurrentPortPublished {
        let prior = self.slot.value.replace(value);
        let replaced = prior.is_some();
        self.slot.generation = self.generation;
        *self.available -= usize::from(!replaced);
        let identity = PayloadHandle(Handle {
            epoch: destination.epoch,
            slot: PayloadLocation::CurrentPort(destination.port),
            generation: self.generation,
        });
        if let Some(old) = destination.row.replace(identity) {
            if !replaced {
                *destination.release = Some(old);
            }
        }
        drop(prior);
        CurrentPortPublished { replaced }
    }
}

/// Binding-owned values for consecutive canonical ports with the same Rust type.
pub struct CurrentPorts<T, const FIRST: u32, const N: usize>([Slot<T>; N]);

impl<T, const FIRST: u32, const N: usize> CurrentPorts<T, FIRST, N> {
    /// Maps a canonical port to its typed slot within this range.
    fn slot(&self, port: PortIndex) -> Option<&Slot<T>> {
        self.0.get(port.as_u32().wrapping_sub(FIRST) as usize)
    }

    /// Borrows a writable slot only for ports in this range.
    fn slot_mut(&mut self, port: PortIndex) -> Option<&mut Slot<T>> {
        self.0.get_mut(port.as_u32().wrapping_sub(FIRST) as usize)
    }

    /// Borrows the current value of the given port.
    pub fn value(&self, port: PortIndex) -> Option<&T> {
        self.slot(port)?.value.as_ref()
    }

    /// Checks every generation needed by an accepted result before its first publication.
    pub fn has_generations(&self, port: PortIndex, writes: usize) -> bool {
        self.slot(port).is_some_and(|slot| {
            u64::try_from(writes).is_ok_and(|count| slot.generation.checked_add(count).is_some())
        })
    }
}

impl<T, const FIRST: u32, const N: usize> Default for CurrentPorts<T, FIRST, N> {
    fn default() -> Self {
        Self(core::array::from_fn(|_| Slot::default()))
    }
}

/// An admission reservation identity.
pub type AdmissionId = Handle<AdmissionSlot>;

/// A deferred operation identity.
pub type OperationId = Handle<OperationSlot>;

/// A fixed-domain generational value pool used beneath payload and record storage.
///
/// Insertion scans for an unused non-retired slot; removal validates epoch and generation before moving its value out.
/// Unlike [`PayloadPool`], its public identities are copyable and do not enforce the payload transfer protocol by type.
pub struct Pool<K: Key, T, B: TableStorage<K, Slot<T>>> {
    /// Execution timeline shared by this pool and its handles.
    epoch: ExecutionEpoch,
    /// Complete typed domain of reusable owned-value slots.
    slots: B,
    /// Key and value type association without additional runtime storage.
    marker: PhantomData<(K, T)>,
}

impl<K: Key, T, B: TableStorage<K, Slot<T>>> Pool<K, T, B> {
    /// Creates an empty pool from a complete slot table.
    pub fn new(epoch: ExecutionEpoch, slots: B) -> Result<Self, ExecutionError> {
        if slots.view().values().any(|s| s.value.is_some()) {
            return Err(ExecutionError::Invocation);
        }
        Ok(Self {
            epoch,
            slots,
            marker: PhantomData,
        })
    }
    /// Inserts a value or returns its ownership with the error.
    pub fn insert(&mut self, value: T) -> Result<Handle<K>, (ExecutionError, T)> {
        let key = self
            .slots
            .view()
            .iter()
            .find(|(_, s)| s.value.is_none() && s.generation < u64::MAX)
            .map(|(k, _)| k);
        let Some(slot) = key else {
            let error = if self.slots.view().values().any(|slot| slot.value.is_none()) {
                ExecutionError::GenerationExhausted
            } else {
                ExecutionError::Capacity { resource: "pool" }
            };
            return Err((error, value));
        };
        let mut rows = self.slots.view_mut();
        let row = rows.get_mut(slot).unwrap();
        row.generation += 1;
        row.value = Some(value);
        Ok(Handle {
            epoch: self.epoch,
            slot,
            generation: row.generation,
        })
    }
    /// Borrows a value after epoch and generation validation.
    pub fn get(&self, id: Handle<K>) -> Result<&T, ExecutionError> {
        if id.epoch != self.epoch {
            return Err(ExecutionError::StaleIdentity);
        }
        self.slots
            .view()
            .get(id.slot)
            .filter(|s| s.generation == id.generation)
            .and_then(|s| s.value.as_ref())
            .ok_or(ExecutionError::StaleIdentity)
    }
    /// Removes a value exactly once.
    pub fn take(&mut self, id: Handle<K>) -> Result<T, ExecutionError> {
        self.get(id)?;
        Ok(self
            .slots
            .view_mut()
            .get_mut(id.slot)
            .unwrap()
            .value
            .take()
            .unwrap())
    }
}

/// Declared scheduler domain lengths and resource capacities for setup validation.
///
/// Complete domain lengths must match compiled topology.
/// The machine separately verifies concrete resources instead of treating this declaration as proof of initialized storage.
#[derive(Clone, Copy, Debug)]
pub struct StorageShape {
    /// Complete reactor rows.
    pub reactors: usize,
    /// Complete action rows.
    pub actions: usize,
    /// Complete mode rows.
    pub modes: usize,
    /// Complete scope rows.
    pub scopes: usize,
    /// Complete reaction rows.
    pub reactions: usize,
    /// Event slots.
    pub events: usize,
    /// Active invocation and returned-header rows.
    pub active_invocations: usize,
    /// Pending report commands.
    pub commands: usize,
    /// Admission slots.
    pub admissions: usize,
}

/// Concrete bounded scheduler storage.
pub mod scheduler;
