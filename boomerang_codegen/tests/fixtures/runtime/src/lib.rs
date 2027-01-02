#![no_std]
//! Independent target consumer of actual generated replacement execution.
//!
//! ## Feature flags
#![doc = document_features::document_features!()]

/// Move-only owned payload shared by two different Rust aliases.
#[derive(Debug)]
#[cfg_attr(feature = "oversized-payload", repr(align(32768)))]
pub struct Token(pub u32);
impl Drop for Token {
    fn drop(&mut self) {
        #[cfg(test)]
        if self.0 == 7 && EXHAUST.load(Ordering::SeqCst) {
            use boomerang_runtime::{error::ExecutionError, execution::failure::FailureSignal};
            FIXTURE_SIGNAL.with(|signal| {
                assert_eq!(signal.failure(), Some(ExecutionError::Invocation));
            });
        }
        #[cfg(all(test, feature = "release-case"))]
        if self.0 == 1 {
            use boomerang_runtime::{error::ExecutionError, execution::failure::FailureSignal};
            FIXTURE_SIGNAL.with(|signal| signal.latch(ExecutionError::Platform));
        }
        DROPS.fetch_add(1, Ordering::SeqCst);
    }
}
/// Move-only application state owned independently by each reactor.
#[cfg_attr(feature = "oversized-state", repr(align(32768)))]
pub struct OwnedState(pub u32);
impl Drop for OwnedState {
    fn drop(&mut self) {
        STATE_DROPS.fetch_add(1, Ordering::SeqCst);
    }
}
pub type PortValue = Token;
pub type ActionValue = Token;
#[cfg(any(test, feature = "hosted"))]
extern crate std;
use core::sync::atomic::{AtomicU32, Ordering};
pub mod deadline_node;
pub mod external;
pub mod history_node;
pub mod modal;
pub mod node;
pub mod periodic;
pub mod release_node;
pub mod reset_node;
/// Count application initializers separately from scheduler setup.
pub static INITIALIZERS: AtomicU32 = AtomicU32::new(0);
/// Construct independent concrete application state.
pub fn initialize() -> OwnedState {
    let id = INITIALIZERS.fetch_add(1, Ordering::SeqCst) + 1;
    assert_ne!(
        id,
        PANIC_INIT.load(Ordering::SeqCst),
        "injected initializer failure"
    );
    OwnedState(id)
}
/// Record callbacks without allocation.
pub fn record(id: u32, tag: boomerang_runtime::time::Tag, value: u32) {
    let index = TRACE_LEN.fetch_add(1, Ordering::SeqCst) as usize;
    TRACE[index].store(
        (u64::from(id) << 48)
            | ((tag.offset().as_nanos() as u64) << 24)
            | (tag.microstep() << 16)
            | u64::from(value),
        Ordering::SeqCst,
    );
}
/// Count concrete payload destruction.
pub fn reject_shutdown() -> bool {
    REJECT_SHUTDOWN.load(Ordering::SeqCst)
}
/// Inject a callback report that the lifecycle contract rejects.
pub static REJECT_SHUTDOWN: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);
/// Return whether the authored callback exhausts its journal.
pub fn exhaust() -> bool {
    EXHAUST.load(Ordering::SeqCst)
}
/// Inject callback journal exhaustion without changing generated dispatch.
pub static EXHAUST: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
#[cfg(test)]
std::thread_local! {
    static FIXTURE_SIGNAL: boomerang_runtime::execution::failure::DeterministicSignal =
        Default::default();
}
/// Count all concrete payload drops.
pub static DROPS: AtomicU32 = AtomicU32::new(0);
/// Count concrete application-state destruction.
pub static STATE_DROPS: AtomicU32 = AtomicU32::new(0);
/// Inject one initializer panic to verify partial ownership cleanup.
pub static PANIC_INIT: AtomicU32 = AtomicU32::new(0);
/// Fixed trace records preserve bounded callback execution.
pub static TRACE: [core::sync::atomic::AtomicU64; 32] =
    [const { core::sync::atomic::AtomicU64::new(0) }; 32];
/// Number of occupied fixed trace records.
pub fn delivered() {
    DELIVERIES.fetch_add(1, Ordering::SeqCst);
}
/// Count modal payload deliveries.
pub static DELIVERIES: AtomicU32 = AtomicU32::new(0);
/// Record modal callback entry.
pub fn mode_entered() {
    MODE_ENTRIES.fetch_add(1, Ordering::SeqCst);
}
/// Count generated initially active mode callbacks.
pub static MODE_ENTRIES: AtomicU32 = AtomicU32::new(0);
/// Number of occupied fixed trace records.
pub static TRACE_LEN: AtomicU32 = AtomicU32::new(0);
#[cfg(feature = "resource-manifest")]
pub mod layout_probe;
#[cfg(feature = "resource-manifest")]
pub type Application = generated::GeneratedApplication<layout_probe::ProbeClock, layout_probe::ProbeSignal>;
/// Compiler-owned portable application definitions.
pub mod generated {
    include!(concat!(env!("OUT_DIR"), "/boomerang.rs"));

    #[cfg(all(test, feature = "release-case"))]
    pub(super) fn preload_port(
        bindings: &mut ApplicationBindings,
    ) -> runtime::storage::PayloadHandle {
        bindings
            .storage
            .pool
            .set_current_port(
                &mut bindings.states.current.p0,
                PortIndex::new(0),
                crate::Token(42),
            )
            .unwrap_or_else(|_| panic!("test port must start empty"))
    }
}

#[cfg(all(
    test,
    not(any(
        feature = "timer-case",
        feature = "modal-case",
        feature = "history-case",
        feature = "deadline-case"
    ))
))]
mod test;

/// Record native direct commitment without changing scheduler policy.
pub fn physical_effect(
    _tag: boomerang_runtime::time::Tag,
) -> boomerang_runtime::sched::effects::DirectOutcome {
    #[cfg(feature = "hosted")]
    {
        let _ = PHYSICAL_TIME.set(std::time::Instant::now());
    }
    boomerang_runtime::sched::effects::DirectOutcome::Committed
}
/// Record the typed physical input delivered to the authored reaction.
pub fn native_received(value: u32) {
    NATIVE_VALUE.store(value, Ordering::SeqCst);
}
/// Last authored native input payload.
pub static NATIVE_VALUE: AtomicU32 = AtomicU32::new(0);
/// First native commitment instant, recorded without allocator-backed locking.
#[cfg(feature = "hosted")]
pub static PHYSICAL_TIME: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

/// Select an authored invalid delayed command after a known physical commitment.
pub fn fail_input() -> bool {
    FAIL_INPUT.load(Ordering::SeqCst)
}
/// Inject an invalid report through actual authored callback code.
pub static FAIL_INPUT: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Invalid target exports exercise actual generated compilation guards.
#[cfg(any(
    feature = "missing-export",
    feature = "wrong-type",
    feature = "fingerprint-mismatch",
    feature = "abi-mismatch"
))]
pub mod broken;

/// Application-owned native construction over the common compiler output.
#[cfg(feature = "hosted")]
pub fn native_application(
    epoch: boomerang_runtime::time::ExecutionEpoch,
) -> Result<
    generated::GeneratedApplication<boomerang_hosted::NativeClock>,
    boomerang_runtime::error::SetupError<'static>,
> {
    use boomerang_runtime::execution::setup::{ExecutionProfile, Pacing};
    generated::GeneratedApplication::new(
        ExecutionProfile {
            epoch,
            pacing: Pacing::Native,
            physical_mapping: true,
            allow_execute_late: false,
        },
        boomerang_hosted::NativeClock::new().bind(epoch),
    )
}
