//! Measurement fixtures for the isolated native allocation test process.
pub mod input;
pub mod leases;
/// Measures one actual runtime operation after setup.
pub trait Meter {
    /// Runs one measured operation.
    fn measure<R>(&mut self, operation: impl FnOnce() -> R) -> R;
}
