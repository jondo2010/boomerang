//! Translate accepted scheduler events into evidence outside the admission gate.
use boomerang_runtime::time::Tag;
#[cfg(feature = "replay")]
use {
    boomerang_replay::Recorder,
    boomerang_runtime::{error::ExecutionError, sched::machine::Accepted},
    boomerang_runtime_types::image::PortIndex,
    std::any::Any,
};

/// Select one binding before the first scheduler turn. Ordinary runs use the unit type.
pub trait CaptureBinding {
    /// Enable accepted occurrence reporting.
    const ENABLED: bool;
    /// Activate scheduler verification independently of output recording.
    const VERIFY: bool = false;
    /// Restore an external replay cutoff even when a graceful request arrives earlier.
    const EXTERNAL_CUTOFF: bool = false;
    /// Bound logical execution without requesting application shutdown.
    #[cfg(feature = "replay")]
    fn verification_limit(&self) -> core::ops::Bound<Tag> {
        core::ops::Bound::Unbounded
    }
    /// Stop dispatch when validation rejects an accepted event or a silent interval.
    #[cfg(feature = "replay")]
    fn verify(
        &mut self,
        _: boomerang_runtime::sched::machine::Verification,
    ) -> Result<core::ops::ControlFlow<()>, ExecutionError> {
        Ok(core::ops::ControlFlow::Continue(()))
    }
    /// Return the independent logical verification limit.
    fn guard(&self) -> Option<Tag> {
        None
    }

    /// Borrow the current value only for a successful port installation.
    #[cfg(feature = "replay")]
    fn accepted<'a>(
        &mut self,
        _: Accepted,
        _: impl FnOnce(PortIndex) -> Result<&'a dyn Any, ExecutionError>,
    ) -> Result<(), ExecutionError> {
        Ok(())
    }

    /// Return evidence after the worker releases its runtime storage.
    #[cfg(feature = "replay")]
    fn finish(self) -> Option<Box<Recorder>>
    where
        Self: Sized,
    {
        None
    }
}

impl CaptureBinding for () {
    const ENABLED: bool = false;
}

#[cfg(feature = "replay")]
impl CaptureBinding for Box<Recorder> {
    const ENABLED: bool = true;

    fn guard(&self) -> Option<Tag> {
        self.as_ref().guard()
    }

    fn accepted<'a>(
        &mut self,
        event: Accepted,
        value: impl FnOnce(PortIndex) -> Result<&'a dyn Any, ExecutionError>,
    ) -> Result<(), ExecutionError> {
        match event {
            Accepted::Port(port, tag) => self
                .capture_port(port, tag, value(port)?)
                .map_err(|_| ExecutionError::Invocation)?,
            Accepted::Stop(request, tag) => self.accepted_stop(tag, request),
            Accepted::Mode(..) => {}
            Accepted::Guard => self.reached_limit(),
            Accepted::End(terminal, boundary) => self.end(terminal, boundary),
        }
        Ok(())
    }

    fn finish(self) -> Option<Box<Recorder>> {
        Some(self)
    }
}
