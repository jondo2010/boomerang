//! Bounded shared payload storage for reactor port publications.
//!
//! Reactor bindings use this subsystem when ports and local route deliveries share one concrete payload value.
//! [`LeaseArena<T, N>`](LeaseArena) stores the actual `T` values.
//! For a lease-based connection, per-Enclave [`PayloadPool`](super::PayloadPool) entries hold tokens for source and destination ports.
//! The scheduler retains handles to those local entries. Bindings resolve each token to a shared payload reference.
//!
//! For a Source reactor connected to two Sink reactors:
//!
//! 1. Source bindings move one published value into an arena cell.
//! 2. The Source port's local payload entry owns the initial lease token.
//! 3. Publication retains another token for each Sink's route delivery.
//! 4. Each Sink reads the same stored `T` through its delivered token.
//! 5. Final token release returns the value for destruction outside the metadata gate.
//!
//! Sharing works within one Enclave or across Enclaves that share an address space.
//! Application bindings select each arena's scope, payload type, and capacity.
//! One arena can serve several ports with the same payload type.
//! `N` limits simultaneously retained payload values, including earlier publications whose consumers still hold tokens.
//! Ordinary intra-Enclave connections also support direct value storage in [`PayloadPool`](super::PayloadPool).
//!
//! [`LeaseArena`] owns fixed payload cells. [`LeasePool`] owns their generations and reference counts.
//! The pool's sealed metadata table and the arena's borrowed cell view use the same [`PayloadSlot`] keys.
//! Both domains contain exactly `N` entries.
//!
//! Insertion moves a value into an unused cell. Retention issues another token without cloning the value.
//! Final release returns the value for destruction outside the platform gate.
//! Readers borrow immutable values without accessing the metadata gate.
//! The arena outlives all tokens; destroying the metadata pool preserves readable values.
//! Core tokens require explicit release. Dropping them without release keeps their slot obligations until arena destruction.
//!
//! [`LeaseBacking`] combines those cells with a platform gate over opaque [`LeaseState`].
//! [`LeaseOwner`] seals the backing association before publication and retains stable ownership through each [`RetainedLease`].
//! Borrowed construction needs no allocator.
//! `boomerang_hosted::OwnedLeasePool` wraps this interface with one shared allocation and automatic token release.

use super::{inline_table, ExecutionEpoch, ExecutionError, Handle, InlineTable, PayloadSlot};
use core::cell::UnsafeCell;
use tinymap::TinyMapRef;

mod backing;
pub use backing::{LeaseBacking, LeaseGate, LeaseOwner, LeaseState, RetainedLease};

#[cfg(test)]
mod test;

/// Platform-selected lease and pool types used by compiler-generated route bindings.
///
/// Platform adapters implement this trait. Generated applications use its associated types for each concrete port payload.
/// Generated resource preparation or explicit platform assembly creates pools before authored state factories run.
/// This trait selects no allocator, synchronization mechanism, or execution owner.
///
/// Tokens must release their counted obligation when dropped. Retention must preserve the original immutable value.
/// Insertion and retention delegate to the runtime lease operations through the platform adapter.
pub trait LeaseStorage: 'static {
    /// Number of distinct payload cells supplied by each pool from this adapter.
    const CAPACITY: usize;
    /// Immutable token for a concrete payload type, with automatic obligation release on drop.
    type Lease<T: 'static>: AsRef<T> + 'static;
    /// Platform-owned bounded backing for concrete values of type `T`.
    type Pool<T: 'static>;
    /// Moves `value` into `pool`, or returns its original ownership after rejection.
    fn insert<T: 'static>(
        pool: &Self::Pool<T>,
        value: T,
    ) -> Result<Self::Lease<T>, (ExecutionError, T)>;
    /// Retains one obligation through the token's original backing without cloning the payload.
    fn retain<T: 'static>(lease: &Self::Lease<T>) -> Result<Self::Lease<T>, ExecutionError>;
}

/// Optional construction capability for a platform lease storage policy.
///
/// Platform adapters implement this trait when they can create backing for any generated source payload type.
/// Generated whole-Enclave preparation calls it once per distinct outbound source port before authored state initialization.
/// Hosted storage allocates its native backing here, on the assigned worker.
/// The base [`LeaseStorage`] trait remains sufficient for platforms that supply explicit preallocated pools.
pub trait LeasePoolFactory: LeaseStorage {
    /// Creates an empty source pool for execution `epoch` with the policy's declared capacity.
    /// Construction errors fail resource preparation before any authored state factory executes.
    fn create_pool<T: 'static>(epoch: ExecutionEpoch) -> Result<Self::Pool<T>, ExecutionError>;
}

/// Caller-owned stable backing, exclusively bound before workers receive leases.
pub struct LeaseArena<T, const N: usize> {
    /// Stable value slots that only the bound pool can modify.
    cells: [UnsafeCell<Option<T>>; N],
}

impl<T, const N: usize> Default for LeaseArena<T, N> {
    fn default() -> Self {
        Self {
            cells: core::array::from_fn(|_| UnsafeCell::new(None)),
        }
    }
}

impl<T, const N: usize> LeaseArena<T, N> {
    /// Resolves one private token's typed slot in the fixed cell domain.
    fn cell(&self, slot: PayloadSlot) -> &UnsafeCell<Option<T>> {
        TinyMapRef::<PayloadSlot, _>::from_slice(&self.cells)
            .get(slot)
            .expect("lease arena and metadata share the slot domain")
    }
}

// SAFETY: only the uniquely bound metadata pool writes cells. Live leases prevent final removal.
// Pool mutation requires exclusive access. Published values remain immutable throughout their lease lifetimes.
unsafe impl<T: Send + Sync, const N: usize> Sync for LeaseArena<T, N> {}

/// Private fixed ownership metadata. Safe external storage implementations cannot alter its invariants.
#[derive(Default)]
struct LeaseSlot {
    /// Distinguishes successive values in the same arena slot.
    generation: u64,
    /// Outstanding lease obligations before the pool can remove the value.
    references: u32,
}

/// One immutable read and ownership lease. Only pool retention creates additional tokens.
///
/// Dropping a token retains its obligation until arena destruction. Explicit release permits bounded slot reuse.
/// The arena outlives every readable token, including tokens retained after metadata pool destruction.
pub struct PayloadLease<'a, T> {
    /// Arena address for identity checks across pools.
    arena: *const (),
    /// Stable cell that holds the immutable leased value.
    cell: &'a UnsafeCell<Option<T>>,
    /// Execution epoch, slot and generation for this lease.
    id: Handle<PayloadSlot>,
}

impl<T> core::fmt::Debug for PayloadLease<'_, T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("PayloadLease")
            .field("id", &self.id)
            .finish()
    }
}

// SAFETY: shared T remains immutable. Final metadata retirement consumes every live token before moving T.
unsafe impl<T: Send + Sync> Send for PayloadLease<'_, T> {}

// SAFETY: reads return shared T references; token consumption requires exclusive ownership.
unsafe impl<T: Send + Sync> Sync for PayloadLease<'_, T> {}

impl<T> PayloadLease<'_, T> {
    /// Borrows the immutable value without accessing or retaining a metadata gate.
    pub fn get(&self) -> &T {
        // SAFETY: insertion initialized this cell before issuing the token. Only final release removes it.
        // Final release consumes every token. This reference cannot outlive its borrowed token.
        unsafe {
            (&*self.cell.get())
                .as_ref()
                .expect("live lease has a value")
        }
    }
}

/// Unique metadata owner for one stable arena. A platform gate serializes its short operations.
///
/// Final release returns T for destruction after the gate returns. Pool destruction never drops arena values.
pub struct LeasePool<'a, T, const N: usize> {
    /// Stable backing that outlives all leases.
    arena: &'a LeaseArena<T, N>,
    /// Exclusive accounting for slot reuse and final release.
    metadata: LeaseMetadata<N>,
}

impl<'a, T, const N: usize> LeasePool<'a, T, N> {
    /// Binds an empty arena to one metadata owner for `epoch`.
    /// Rejects an occupied arena or a capacity outside the [`PayloadSlot`] key domain.
    pub fn new(
        epoch: ExecutionEpoch,
        arena: &'a mut LeaseArena<T, N>,
    ) -> Result<Self, ExecutionError> {
        if N > <PayloadSlot as tinymap::Key>::MAX_LEN
            || arena.cells.iter_mut().any(|cell| cell.get_mut().is_some())
        {
            return Err(ExecutionError::StaleIdentity);
        }
        Ok(Self {
            arena,
            metadata: LeaseMetadata::new(epoch)?,
        })
    }
    /// Moves a value into bounded immutable storage.
    pub fn insert(&mut self, value: T) -> Result<PayloadLease<'a, T>, (ExecutionError, T)> {
        self.metadata.insert(self.arena, value)
    }
    /// Adds one checked fan-out obligation.
    pub fn retain(
        &mut self,
        lease: &PayloadLease<'a, T>,
    ) -> Result<PayloadLease<'a, T>, ExecutionError> {
        self.metadata.retain(self.arena, lease)
    }
    /// Returns final ownership for destruction outside the gate.
    pub fn release(
        &mut self,
        lease: PayloadLease<'a, T>,
    ) -> Result<Option<T>, (ExecutionError, PayloadLease<'a, T>)> {
        self.metadata.release(self.arena, lease)
    }
}

/// Ownership records separate from the arena's immutable values.
struct LeaseMetadata<const N: usize> {
    /// Execution that issued the leases.
    epoch: ExecutionEpoch,
    /// Generation and outstanding lease count for each arena cell.
    slots: InlineTable<PayloadSlot, LeaseSlot, N>,
}
impl<const N: usize> LeaseMetadata<N> {
    /// Initializes every slot with zero references for this execution.
    fn new(epoch: ExecutionEpoch) -> Result<Self, ExecutionError> {
        Ok(Self {
            epoch,
            slots: inline_table(N, |_| LeaseSlot::default())?,
        })
    }
    /// Moves a value into fixed storage without allocation or application callbacks.
    fn insert<'a, T>(
        &mut self,
        backing: &'a LeaseArena<T, N>,
        value: T,
    ) -> Result<PayloadLease<'a, T>, (ExecutionError, T)> {
        let free = self
            .slots
            .as_ref()
            .iter()
            .find(|(_, slot)| slot.references == 0 && slot.generation < u64::MAX)
            .map(|(key, _)| key);
        let Some(key) = free else {
            let error = if self
                .slots
                .as_ref()
                .values()
                .any(|slot| slot.references == 0)
            {
                ExecutionError::GenerationExhausted
            } else {
                ExecutionError::Capacity {
                    resource: "route payloads",
                }
            };
            return Err((error, value));
        };
        let arena = core::ptr::from_ref(backing).cast();
        let mut slots = self.slots.as_mut();
        let slot = &mut slots[key];
        slot.generation += 1;
        slot.references = 1;
        // Both domains contain N entries. The borrowed view preserves the arena's stable cell addresses.
        let cell = backing.cell(key);
        // SAFETY: zero references excludes issued readers. Final release left the cell empty.
        // Exclusive arena binding prevents another metadata owner from writing this cell.
        unsafe {
            *cell.get() = Some(value);
        }
        Ok(PayloadLease {
            arena,
            cell,
            id: Handle {
                epoch: self.epoch,
                slot: key,
                generation: slot.generation,
            },
        })
    }
    /// Checks that the lease identifies a live generation in this arena and epoch.
    fn validate<T>(
        &self,
        backing: &LeaseArena<T, N>,
        lease: &PayloadLease<'_, T>,
    ) -> Result<(), ExecutionError> {
        if lease.arena != core::ptr::from_ref(backing).cast()
            || lease.id.epoch != self.epoch
            || !self
                .slots
                .as_ref()
                .get(lease.id.slot)
                .is_some_and(|slot| slot.generation == lease.id.generation && slot.references != 0)
        {
            return Err(ExecutionError::StaleIdentity);
        }
        Ok(())
    }
    /// Adds one checked fan-out obligation without touching the immutable value.
    fn retain<'a, T>(
        &mut self,
        backing: &LeaseArena<T, N>,
        lease: &PayloadLease<'a, T>,
    ) -> Result<PayloadLease<'a, T>, ExecutionError> {
        self.validate(backing, lease)?;
        let mut slots = self.slots.as_mut();
        let slot = &mut slots[lease.id.slot];
        slot.references = slot
            .references
            .checked_add(1)
            .ok_or(ExecutionError::GenerationExhausted)?;
        Ok(PayloadLease {
            arena: lease.arena,
            cell: lease.cell,
            id: lease.id,
        })
    }
    /// Returns final concrete ownership for destruction outside every gate.
    fn release<'a, T>(
        &mut self,
        backing: &LeaseArena<T, N>,
        lease: PayloadLease<'a, T>,
    ) -> Result<Option<T>, (ExecutionError, PayloadLease<'a, T>)> {
        if let Err(error) = self.validate(backing, &lease) {
            return Err((error, lease));
        }
        let mut slots = self.slots.as_mut();
        let slot = &mut slots[lease.id.slot];
        slot.references -= 1;
        if slot.references != 0 {
            return Ok(None);
        }
        // SAFETY: this consumed token was the final counted lease. No get borrow survives token consumption.
        // Returning T transfers destruction outside the gate. The empty cell permits checked reuse.
        Ok(unsafe { (&mut *lease.cell.get()).take() })
    }
}
