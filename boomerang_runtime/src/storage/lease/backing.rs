//! Stable backing ownership for platform lease adapters.
//!
//! Reactor bindings use this interface to retain shared port payloads while source ports and destination deliveries hold tokens.
//! The backing owns the actual values; tokens keep that backing alive within one Enclave or across Enclaves with shared memory.
//!
//! The platform constructs a gate around one opaque [`LeaseState`].
//! [`LeaseOwner::bind`] associates that state with the actual backing before any token publication.
//! Each metadata operation checks this association and its execution epoch before it accesses payload cells.
//! A gate that exchanges states between backings therefore rejects mutation without invalidating existing reads.
//!
//! [`CloneStableDeref`] keeps the backing at one address across owner moves and clones.
//! Borrowed owners retain the caller's exclusive backing borrow through their returned lifetime.
//! Retained tokens keep one backing owner and one counted payload obligation.
//! Reads need no metadata access. Final release returns the value after the gate operation ends.

use super::{
    ExecutionEpoch, ExecutionError, Handle, LeaseArena, LeaseMetadata, PayloadLease, PayloadSlot,
};
use core::marker::PhantomPinned;
use stable_deref_trait::CloneStableDeref;

/// Platform gate over one opaque lease state.
///
/// Platform adapters implement this trait; compiler-generated application definitions do not.
/// The gate constructor receives its initial state from [`LeaseBacking::new`].
/// `with` supplies exclusive access for one bounded metadata operation.
/// The core validates the state's backing association before any payload mutation.
pub trait LeaseGate<const N: usize> {
    /// Executes one operation with exclusive access to the retained opaque state.
    fn with<R>(&self, operation: impl FnOnce(&mut LeaseState<N>) -> R) -> R;
}

/// Opaque generations, reference counts, epoch, and sealed backing association.
///
/// Only [`LeaseBacking::new`] creates this state. Adapters can store it but cannot clone, reset, or inspect its fields.
/// Exchanging whole states between gates causes subsequent metadata operations to reject the mismatched backing.
pub struct LeaseState<const N: usize> {
    /// Existing typed slot generations, ownership counts, and execution epoch.
    metadata: LeaseMetadata<N>,
    /// Bound arena address used only for equality checks, never for pointer reconstruction or cell access.
    arena: Option<usize>,
}

impl<const N: usize> LeaseState<N> {
    /// Checks the sealed arena association and epoch before any metadata operation.
    fn validate<T>(
        &self,
        arena: &LeaseArena<T, N>,
        epoch: ExecutionEpoch,
    ) -> Result<(), ExecutionError> {
        if self.arena != Some(core::ptr::from_ref(arena).addr()) || self.metadata.epoch != epoch {
            return Err(ExecutionError::StaleIdentity);
        }
        Ok(())
    }
}

/// Fixed payload cells and platform-gated ownership metadata.
///
/// Setup creates this value before it places it in stable storage.
/// [`LeaseOwner::bind`] requires unique access to that storage before it seals the association.
/// [`LeaseOwner::borrowed`] supplies the corresponding allocator-free construction path.
/// Owners expose neither mutable backing access nor an unbinding operation.
pub struct LeaseBacking<T, const N: usize, M> {
    /// Fixed immutable payload cells shared by retained tokens.
    arena: LeaseArena<T, N>,
    /// Platform storage and exclusive access for the single opaque state.
    metadata: M,
    /// Prevents pinned owners from extracting the backing through `Pin::into_inner`.
    _pinned: PhantomPinned,
}

impl<T, const N: usize, M: LeaseGate<N>> LeaseBacking<T, N, M> {
    /// Creates empty cells and passes their initial opaque state to `gate`.
    ///
    /// `epoch` identifies this execution's ownership records. `gate` constructs the platform's metadata storage.
    /// Construction does not bind an address; place the result in stable storage before owner binding.
    pub fn new(
        epoch: ExecutionEpoch,
        gate: impl FnOnce(LeaseState<N>) -> M,
    ) -> Result<Self, ExecutionError> {
        Ok(Self {
            arena: LeaseArena::default(),
            metadata: gate(LeaseState {
                metadata: LeaseMetadata::new(epoch)?,
                arena: None,
            }),
            _pinned: PhantomPinned,
        })
    }

    /// Seals one empty backing association during exclusive setup access.
    fn bind(&mut self) -> Result<ExecutionEpoch, ExecutionError> {
        if self
            .arena
            .cells
            .iter_mut()
            .any(|cell| cell.get_mut().is_some())
        {
            return Err(ExecutionError::StaleIdentity);
        }
        let arena = core::ptr::from_ref(&self.arena).addr();
        self.metadata.with(|state| {
            if state.arena.is_some() {
                return Err(ExecutionError::StaleIdentity);
            }
            state.arena = Some(arena);
            Ok(state.metadata.epoch)
        })
    }
}

/// Stable backing owner with a sealed execution epoch.
///
/// Clones retain the same backing without cloning payloads or ownership metadata.
/// Construction consumes exclusive setup access. Later methods expose no mutable owner access.
pub struct LeaseOwner<O> {
    /// Stable allocation owner or shared borrow; clones dereference the same backing.
    owner: O,
    /// Epoch retained when exclusive setup sealed the backing association.
    epoch: ExecutionEpoch,
}

impl<O: Clone> Clone for LeaseOwner<O> {
    fn clone(&self) -> Self {
        Self {
            owner: self.owner.clone(),
            epoch: self.epoch,
        }
    }
}

impl<T, const N: usize, M: LeaseGate<N>, O> LeaseOwner<O>
where
    O: CloneStableDeref<Target = LeaseBacking<T, N, M>>,
{
    /// Consumes stable `owner` and seals its backing through exclusive setup access.
    ///
    /// `unique` returns a mutable reference only while that owner has no aliases; native setup uses `Arc::get_mut`.
    /// The returned reference must identify the original stable dereference target.
    /// Failure returns `owner` without publishing a token.
    pub fn bind(
        mut owner: O,
        unique: for<'a> fn(&'a mut O) -> Option<&'a mut LeaseBacking<T, N, M>>,
    ) -> Result<Self, (ExecutionError, O)> {
        let target = core::ptr::from_ref(&*owner);
        let result = match unique(&mut owner) {
            Some(backing) if core::ptr::eq(target, core::ptr::from_ref(backing)) => backing.bind(),
            _ => Err(ExecutionError::StaleIdentity),
        };
        // A safe projection can replace the owner and return a reference to leaked original storage.
        // Verify the retained owner as well as the projected reference before accepting the association.
        if !core::ptr::eq(target, core::ptr::from_ref(&*owner)) {
            return Err((ExecutionError::StaleIdentity, owner));
        }
        match result {
            Ok(epoch) => Ok(Self { owner, epoch }),
            Err(error) => Err((error, owner)),
        }
    }

    /// Moves `value` into one free cell or returns its original ownership on rejection.
    ///
    /// This operation reuses the bounded slot search. It clones the backing owner after metadata access ends.
    pub fn insert(&self, value: T) -> Result<RetainedLease<O>, (ExecutionError, T)> {
        let id = self.owner.metadata.with(|state| {
            if let Err(error) = state.validate(&self.owner.arena, self.epoch) {
                return Err((error, value));
            }
            state
                .metadata
                .insert(&self.owner.arena, value)
                .map(|lease| lease.id)
        })?;
        Ok(RetainedLease {
            owner: self.clone(),
            id,
        })
    }

    /// Adds a checked payload obligation for `lease` from this same backing and epoch.
    pub fn retain(&self, lease: &RetainedLease<O>) -> Result<RetainedLease<O>, ExecutionError> {
        self.validate_owner(lease)?;
        let id = self.owner.metadata.with(|state| {
            state.validate(&self.owner.arena, self.epoch)?;
            state
                .metadata
                .retain(&self.owner.arena, &lease.owner.borrowed_lease(lease.id))
                .map(|lease| lease.id)
        })?;
        Ok(RetainedLease {
            owner: self.clone(),
            id,
        })
    }

    /// Consumes one same-backing token and returns the value only after its final obligation retires.
    ///
    /// Rejection returns the readable original token. Returned values require destruction outside the gate.
    pub fn release(
        &self,
        lease: RetainedLease<O>,
    ) -> Result<Option<T>, (ExecutionError, RetainedLease<O>)> {
        if let Err(error) = self.validate_owner(&lease) {
            return Err((error, lease));
        }
        lease.release()
    }

    /// Returns whether this backing has no counted payload obligations.
    ///
    /// This observation scans the bounded metadata domain. A mismatched opaque state returns `false`.
    pub fn is_idle(&self) -> bool {
        self.owner.metadata.with(|state| {
            state.validate(&self.owner.arena, self.epoch).is_ok()
                && state
                    .metadata
                    .slots
                    .as_ref()
                    .values()
                    .all(|slot| slot.references == 0)
        })
    }

    /// Checks backing identity before a foreign token reaches the metadata gate.
    fn validate_owner(&self, lease: &RetainedLease<O>) -> Result<(), ExecutionError> {
        if !core::ptr::eq(&*self.owner, &*lease.owner.owner) || self.epoch != lease.owner.epoch {
            return Err(ExecutionError::StaleIdentity);
        }
        Ok(())
    }

    /// Projects a private token for the existing metadata algorithm without creating another obligation.
    fn borrowed_lease<'a>(&'a self, id: Handle<PayloadSlot>) -> PayloadLease<'a, T>
    where
        M: 'a,
    {
        PayloadLease {
            arena: core::ptr::from_ref(&self.owner.arena).cast(),
            cell: self.owner.arena.cell(id.slot),
            id,
        }
    }
}

impl<'a, T, const N: usize, M: LeaseGate<N>> LeaseOwner<&'a LeaseBacking<T, N, M>> {
    /// Seals caller-owned `backing` without allocation.
    ///
    /// The returned owner and every retained token preserve this exclusive borrow's lifetime.
    /// The caller cannot move, replace, or rebind the backing while any such owner or token remains usable.
    pub fn borrowed(backing: &'a mut LeaseBacking<T, N, M>) -> Result<Self, ExecutionError> {
        let epoch = backing.bind()?;
        Ok(Self {
            owner: backing,
            epoch,
        })
    }
}

/// Immutable payload token that retains one stable backing owner.
///
/// Checked retention creates another token without cloning the payload.
/// Explicit release retires the obligation. Dropping this core token preserves that obligation until backing destruction.
/// Native adapters wrap this token to provide automatic release.
pub struct RetainedLease<O> {
    /// One backing owner, retained until this token is consumed or dropped.
    owner: LeaseOwner<O>,
    /// Private typed payload identity with the execution epoch and current slot generation.
    id: Handle<PayloadSlot>,
}

impl<O> core::fmt::Debug for RetainedLease<O> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("RetainedLease")
            .field("id", &self.id)
            .finish()
    }
}

impl<T, const N: usize, M: LeaseGate<N>, O> RetainedLease<O>
where
    O: CloneStableDeref<Target = LeaseBacking<T, N, M>>,
{
    /// Borrows the immutable value without accessing the metadata gate.
    pub fn get(&self) -> &T {
        let cell = self.owner.owner.arena.cell(self.id.slot);
        // SAFETY: this private token retains its backing and one counted payload obligation.
        // Only final release removes the value, and that operation consumes every readable token.
        // Swapped gate states fail identity validation before mutation; they cannot invalidate this read.
        unsafe { (&*cell.get()).as_ref().expect("live lease has a value") }
    }

    /// Retains another obligation through this token's original, validated backing.
    pub fn retain(&self) -> Result<Self, ExecutionError> {
        self.owner.retain(self)
    }

    /// Consumes this token without cloning its backing owner for release.
    ///
    /// Final release returns the value after metadata access ends. Rejection returns this readable token.
    pub fn release(self) -> Result<Option<T>, (ExecutionError, Self)> {
        let result = self.owner.owner.metadata.with(|state| {
            state.validate(&self.owner.owner.arena, self.owner.epoch)?;
            state
                .metadata
                .release(&self.owner.owner.arena, self.owner.borrowed_lease(self.id))
                .map_err(|(error, _)| error)
        });
        result.map_err(|error| (error, self))
    }
}
