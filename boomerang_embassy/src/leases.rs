//! Static storage for compiler-generated route payloads on Embassy.

use boomerang_runtime::{
    error::ExecutionError,
    storage::{LeaseBacking, LeaseGate, LeaseOwner, LeaseState, LeaseStorage, RetainedLease},
    time::ExecutionEpoch,
};
use core::cell::RefCell;
use embassy_sync::blocking_mutex::{raw::CriticalSectionRawMutex, Mutex};

/// Holds one opaque lease state under the platform critical section.
struct EmbassyLeaseGate<const N: usize>(
    #[doc = "Short metadata operations borrow this cell exclusively."]
    Mutex<CriticalSectionRawMutex, RefCell<LeaseState<N>>>,
);

impl<const N: usize> LeaseGate<N> for EmbassyLeaseGate<N> {
    fn with<R>(&self, operation: impl FnOnce(&mut LeaseState<N>) -> R) -> R {
        self.0.lock(|state| operation(&mut state.borrow_mut()))
    }
}

/// Caller-owned fixed backing for one typed source pool.
pub struct EmbassyLeaseBacking<T, const N: usize>(
    #[doc = "The stable payload cells and their critical-section metadata."]
    LeaseBacking<T, N, EmbassyLeaseGate<N>>,
);

/// Stable handle retained by the source pool and its published tokens.
type BackingRef<T, const N: usize> = &'static LeaseBacking<T, N, EmbassyLeaseGate<N>>;

impl<T, const N: usize> EmbassyLeaseBacking<T, N> {
    /// Creates empty backing before the caller moves it into static storage.
    pub fn new(epoch: ExecutionEpoch) -> Result<Self, ExecutionError> {
        LeaseBacking::new(epoch, |state| {
            EmbassyLeaseGate(Mutex::new(RefCell::new(state)))
        })
        .map(Self)
    }

    /// Binds this static backing to a pool without allocation.
    pub fn bind(&'static mut self) -> Result<EmbassyLeasePool<T, N>, ExecutionError> {
        LeaseOwner::borrowed(&mut self.0).map(EmbassyLeasePool)
    }
}

/// Bound access to one source pool.
pub struct EmbassyLeasePool<T: 'static, const N: usize>(
    #[doc = "The owner borrows the source pool's fixed memory."] LeaseOwner<BackingRef<T, N>>,
);

/// Immutable payload token that releases its obligation on drop.
pub struct EmbassyPayloadLease<T: 'static, const N: usize>(
    #[doc = "Present until drop releases the token."] Option<RetainedLease<BackingRef<T, N>>>,
);

impl<T, const N: usize> AsRef<T> for EmbassyPayloadLease<T, N> {
    fn as_ref(&self) -> &T {
        self.0.as_ref().expect("live route payload").get()
    }
}

impl<T, const N: usize> Drop for EmbassyPayloadLease<T, N> {
    fn drop(&mut self) {
        let token = self.0.take().expect("live route payload");
        // Final release returns the owned value after the critical section ends.
        match token.release() {
            Ok(value) => drop(value),
            Err((error, _)) => panic!("route payload release failed: {error:?}"),
        }
    }
}

/// Route storage policy for codegen with explicit static backing for each source.
///
/// Shared use requires a multicore critical-section implementation and a payload that is `Send + Sync`.
pub struct EmbassyLeaseStorage<const N: usize>;

impl<const N: usize> LeaseStorage for EmbassyLeaseStorage<N> {
    const CAPACITY: usize = N;
    type Lease<T: 'static> = EmbassyPayloadLease<T, N>;
    type Pool<T: 'static> = EmbassyLeasePool<T, N>;

    fn insert<T: 'static>(
        pool: &Self::Pool<T>,
        value: T,
    ) -> Result<Self::Lease<T>, (ExecutionError, T)> {
        pool.0
            .insert(value)
            .map(|token| EmbassyPayloadLease(Some(token)))
    }

    fn retain<T: 'static>(lease: &Self::Lease<T>) -> Result<Self::Lease<T>, ExecutionError> {
        lease
            .0
            .as_ref()
            .expect("live route payload")
            .retain()
            .map(|token| EmbassyPayloadLease(Some(token)))
    }
}
