use std::{
    hint::black_box,
    sync::atomic::{AtomicU32, Ordering},
};

/// Concrete move-only payload with the same declaration as the process fixture.
#[derive(Debug)]
pub struct Token(pub u32);
/// Concrete state with a stable instance identity.
pub struct OwnedState(pub u32);
/// Port alias shared with the metadata declaration.
pub type PortValue = Token;
/// Action alias shared with the metadata declaration.
pub type ActionValue = Token;
/// Construction count belongs to this test or benchmark process.
static INITIALIZERS: AtomicU32 = AtomicU32::new(0);
#[cfg(feature = "batch-case")]
static CONCURRENT_STARTS: std::sync::OnceLock<AtomicU32> = std::sync::OnceLock::new();
/// Initialize stable state identities for each isolated consumer.
pub fn initialize() -> OwnedState {
    OwnedState(INITIALIZERS.fetch_add(1, Ordering::Relaxed) + 1)
}
/// Observe authored callback values without allocating a trace.
pub fn record(id: u32, tag: boomerang_runtime::time::Tag, value: u32) {
    #[cfg(feature = "batch-case")]
    if let Some(starts) = CONCURRENT_STARTS.get().filter(|_| value == 0) {
        starts.fetch_add(1, Ordering::AcqRel);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while starts.load(Ordering::Acquire) < 2 {
            assert!(
                std::time::Instant::now() < deadline,
                "startup callbacks did not overlap"
            );
            std::thread::yield_now();
        }
    }
    black_box((id, tag, value));
}
/// Select successful bounded execution.
pub fn exhaust() -> bool {
    false
}
/// Select the ordinary shutdown callback.
pub fn reject_shutdown() -> bool {
    false
}
/// Observe mode callback entry without recording a trace.
pub fn mode_entered() {}
/// Use the same concrete target bindings as the process fixture.
#[path="../../src/node.rs"]
pub mod node;

#[cfg(feature = "resource-manifest")]
type Application = generated::GeneratedApplication<
    generated_runtime::layout_probe::ProbeClock,
    generated_runtime::layout_probe::ProbeSignal,
>;
