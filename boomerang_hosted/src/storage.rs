//! Native lease ownership through the public stable-backing interface.
//!
//! Hosted reactor bindings use these pools to share port payloads within one Enclave or across local Enclaves.
//! Source ports and destination deliveries hold tokens for values in the same backing allocation.
//! For example, a Source binding inserts one output value and retains a token for each Sink delivery.
//! These tokens share the immutable value without copying it.
//! Scheduler queues retain delivery obligations; this module retains the actual typed values.
//!
//! # Capacity and lifetime
//!
//! Generated Enclave preparation or explicit platform assembly creates [`OwnedLeasePool`] before authored reactor initialization.
//! Setup allocates one backing. Each token retains one owner reference to that allocation.
//! Capacity `N` bounds distinct retained values, not fan-out tokens.
//! A value occupies its cell until its final token drops, including tokens from older publications.
//! Tokens keep their backing alive after all pool handles drop.
//!
//! # Synchronization and cost
//!
//! Metadata operations use the native mutex; immutable reads use the core token directly.
//! Insertion scans at most `N` cells. Retention and release perform O(1) metadata work.
//! These operations allocate no additional backing or tokens.
//! Automatic final release destroys the returned payload after the metadata gate returns.
//! Payload destruction and final backing deallocation have their own costs.

use boomerang_runtime::{
    error::ExecutionError,
    storage::{LeaseBacking, LeaseGate, LeaseOwner, LeaseState, RetainedLease},
    time::ExecutionEpoch,
};
use std::sync::{Arc, Mutex};

/// Native serialization for one opaque core ownership state.
struct NativeLeaseGate<const N: usize>(Mutex<LeaseState<N>>);

impl<const N: usize> LeaseGate<N> for NativeLeaseGate<N> {
    fn with<R>(&self, operation: impl FnOnce(&mut LeaseState<N>) -> R) -> R {
        operation(&mut self.0.lock().expect("lease metadata poisoned"))
    }
}

/// One allocation that contains both fixed payload cells and their native metadata gate.
type Backing<T, const N: usize> = LeaseBacking<T, N, NativeLeaseGate<N>>;
/// Stable core owner over the native backing allocation.
type Owner<T, const N: usize> = LeaseOwner<Arc<Backing<T, N>>>;
/// Core token with one retained native backing reference.
type Token<T, const N: usize> = RetainedLease<Arc<Backing<T, N>>>;

/// A setup-allocated immutable payload arena with bounded ownership metadata.
///
/// Clones share the same cells. Insertion and retention allocate no storage.
/// `N` limits simultaneous distinct values; each value can have multiple checked tokens.
///
/// ```
/// use boomerang_hosted::OwnedLeasePool;
/// use boomerang_runtime::time::ExecutionEpoch;
///
/// let pool = OwnedLeasePool::<u32, 1>::new(ExecutionEpoch(1)).unwrap();
/// let source = pool.insert(42).unwrap();
/// let sink = pool.retain(&source).unwrap();
/// drop(source);
/// drop(pool);
/// assert_eq!(*sink.get(), 42);
/// ```
pub struct OwnedLeasePool<T, const N: usize>(Owner<T, N>);
impl<T, const N: usize> Clone for OwnedLeasePool<T, N> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}
impl<T, const N: usize> OwnedLeasePool<T, N> {
    /// Allocates and binds `N` payload cells to the execution identity `epoch` before application initialization.
    ///
    /// Returns the core setup error if capacity validation or stable-backing binding fails.
    pub fn new(epoch: ExecutionEpoch) -> Result<Self, ExecutionError> {
        let backing = LeaseBacking::new(epoch, |state| NativeLeaseGate(Mutex::new(state)))?;
        // Binding also initializes native mutexes that allocate on their first lock.
        LeaseOwner::bind(Arc::new(backing), Arc::get_mut)
            .map(Self)
            .map_err(|(error, _)| error)
    }
    /// Moves a value into a free cell or returns its original ownership.
    ///
    /// `value` becomes immutable through the returned token.
    /// Failure returns `(error, value)` without consuming the caller's payload.
    /// A full pool returns [`ExecutionError::Capacity`]; exhausted free-cell generations return [`ExecutionError::GenerationExhausted`].
    pub fn insert(&self, value: T) -> Result<OwnedPayloadLease<T, N>, (ExecutionError, T)> {
        self.0.insert(value).map(OwnedPayloadLease::new)
    }
    /// Creates one checked fan-out token without cloning the value.
    ///
    /// `lease` must refer to this pool's backing, epoch, and live cell generation.
    /// Failure leaves `lease` unchanged.
    /// Returns [`ExecutionError::StaleIdentity`] for a foreign or stale token.
    /// Returns [`ExecutionError::GenerationExhausted`] if the reference count cannot increase.
    pub fn retain(
        &self,
        lease: &OwnedPayloadLease<T, N>,
    ) -> Result<OwnedPayloadLease<T, N>, ExecutionError> {
        self.0.retain(lease.token()).map(OwnedPayloadLease::new)
    }
}

/// One immutable payload reference with ownership of its stable backing.
///
/// Bindings move tokens into ports or queued deliveries and read the payload through [`Self::get`].
/// Use [`OwnedLeasePool::retain`] for checked fan-out; tokens do not implement `Clone`.
/// Dropping the final token frees its cell and destroys the payload outside the metadata mutex.
pub struct OwnedPayloadLease<T, const N: usize> {
    /// Present until automatic release consumes the core token; permits release without an extra owner clone.
    token: Option<Token<T, N>>,
}
impl<T, const N: usize> core::fmt::Debug for OwnedPayloadLease<T, N> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("OwnedPayloadLease")
            .field("token", &self.token)
            .finish()
    }
}
impl<T, const N: usize> OwnedPayloadLease<T, N> {
    /// Wraps the single backing reference that the core token already retains.
    fn new(token: Token<T, N>) -> Self {
        Self { token: Some(token) }
    }
    /// Borrows the core token before automatic release begins.
    fn token(&self) -> &Token<T, N> {
        self.token.as_ref().expect("live native lease")
    }
    /// Borrows the immutable value without locking metadata.
    pub fn get(&self) -> &T {
        self.token().get()
    }
}
impl<T, const N: usize> Drop for OwnedPayloadLease<T, N> {
    fn drop(&mut self) {
        if let Some(token) = self.token.take() {
            let value = token
                .release()
                .expect("owning token retains valid metadata");
            // The core release returned after gate access. Authored destruction runs outside the gate.
            drop(value);
        }
    }
}

/// Native lease types for portable compiler-generated route bindings.
///
/// `N` bounds distinct values in each source pool. Pools use the existing native stable-backing adapter.
/// The optional `LeasePoolFactory` implementation creates each required pool during generated worker resource preparation.
/// Application startup selects this policy once instead of constructing individual source pools.
pub struct NativeLeaseStorage<const N: usize>;
impl<const N: usize> boomerang_runtime::storage::LeaseStorage for NativeLeaseStorage<N> {
    const CAPACITY: usize = N;
    type Lease<T: 'static> = OwnedPayloadLease<T, N>;
    type Pool<T: 'static> = OwnedLeasePool<T, N>;
    fn insert<T: 'static>(
        pool: &Self::Pool<T>,
        value: T,
    ) -> Result<Self::Lease<T>, (ExecutionError, T)> {
        pool.insert(value)
    }
    fn retain<T: 'static>(lease: &Self::Lease<T>) -> Result<Self::Lease<T>, ExecutionError> {
        lease.token().retain().map(OwnedPayloadLease::new)
    }
}
impl<const N: usize> boomerang_runtime::storage::LeasePoolFactory for NativeLeaseStorage<N> {
    fn create_pool<T: 'static>(epoch: ExecutionEpoch) -> Result<Self::Pool<T>, ExecutionError> {
        OwnedLeasePool::new(epoch)
    }
}
impl<T, const N: usize> AsRef<T> for OwnedPayloadLease<T, N> {
    fn as_ref(&self) -> &T {
        self.get()
    }
}
