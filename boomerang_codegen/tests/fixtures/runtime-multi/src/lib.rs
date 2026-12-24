//! Independent application-owned assembly of portable Source/Sink compiler output.
//!
//! ## Feature flags
#![doc = document_features::document_features!()]

use boomerang_runtime::time::Tag;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Move-only routed value. No `Clone` implementation exists.
#[derive(Debug)]
pub struct Token(pub u32);
impl Drop for Token {
    fn drop(&mut self) {
        DROPS.fetch_add(1, Ordering::SeqCst);
    }
}
/// Counts authored initializers to detect state construction during rejected setup.
pub static FACTORIES: AtomicUsize = AtomicUsize::new(0);
/// Counts final destruction of concrete port values across worker ownership boundaries.
pub static DROPS: AtomicUsize = AtomicUsize::new(0);
/// Authored source state with a scenario-controlled startup callback.
pub struct SourceState {
    pub on_start: Box<dyn FnMut()>,
}
/// Authored sink state with a scenario-controlled receive callback.
pub type Receive = dyn FnMut(Tag, &Token);
pub struct SinkState {
    pub on_receive: Box<Receive>,
}
pub fn source_state() -> SourceState {
    FACTORIES.fetch_add(1, Ordering::SeqCst);
    SourceState {
        on_start: Box::new(|| {}),
    }
}
pub fn sink_state() -> SinkState {
    FACTORIES.fetch_add(1, Ordering::SeqCst);
    SinkState {
        on_receive: Box::new(|_, _| {}),
    }
}
pub fn source_entered(state: &mut SourceState) {
    (state.on_start)();
}
pub fn received(state: &mut SinkState, tag: Tag, value: &Token) {
    (state.on_receive)(tag, value);
}
pub mod consumer;
pub mod producer;
/// Target-independent definitions, prepared resources, and compiler-selected peer attachment.
pub mod generated {
    include!(concat!(env!("OUT_DIR"), "/boomerang.rs"));
    #[cfg(all(feature = "route-less", not(feature = "single-enclave")))]
    pub use self::runtime as source;
}
#[cfg(not(any(feature = "route-less", feature = "single-enclave", feature = "fanout")))]
pub mod application;
#[cfg(all(
    feature = "fanout",
    not(any(feature = "route-less", feature = "single-enclave"))
))]
pub mod fanout;
#[cfg(all(feature = "route-less", not(feature = "single-enclave")))]
pub mod route_less;
#[cfg(not(any(feature = "route-less", feature = "fanout", feature = "single-enclave")))]
pub mod scenarios;
#[cfg(feature = "single-enclave")]
pub mod single;

/// Common execution identity and timing permissions for generated topology variants.
pub fn profile() -> boomerang_runtime::execution::setup::ExecutionProfile {
    boomerang_runtime::execution::setup::ExecutionProfile {
        epoch: boomerang_runtime::time::ExecutionEpoch(73),
        pacing: boomerang_runtime::execution::setup::Pacing::Logical,
        physical_mapping: true,
        allow_execute_late: false,
    }
}
