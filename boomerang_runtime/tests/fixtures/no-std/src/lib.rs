#![no_std]
//! Independent portable consumer with executable startup and timer transitions.
//!
//! ## Feature flags
#![doc = document_features::document_features!()]

pub use boomerang_runtime::{error, execution, sched, storage, time};
#[path = "../../../support/mod.rs"]
pub mod support;
/// Executes a startup invocation and two timer invocations with concrete inline storage.
pub fn execute() -> [time::Tag; 3] {
    support::batch_trace(&mut support::Unmeasured);
    support::startup_timer_trace(&mut support::Unmeasured)
}
#[cfg(test)]
mod test {
    //! Executes the production library through the hosted test harness.
    /// Executes the portable production library and checks its startup and timer trace.
    #[test]
    fn executes_portable_library() {
        let trace = super::execute();
        assert_eq!(trace.map(|tag| tag.offset().as_nanos()), [0, 5, 10]);
        super::support::move_only_admission(&mut super::support::Unmeasured);
        super::support::modal_reset(&mut super::support::Unmeasured);
        super::support::routes::admission_and_leases(&mut super::support::Unmeasured);
        #[cfg(feature = "deferred-effects")]
        super::support::deferred_scopes(&mut super::support::Unmeasured);
    }
}
