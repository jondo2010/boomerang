//! Static clock selection for deployment workers.
//! The runtime samples each clock through the portable Clock trait.

use crate::{HostedSignal, NativeClock};
#[cfg(feature = "output-observation")]
use boomerang_runtime::execution::failure::FailureSignal;
use boomerang_runtime::{
    diagnostics::{Event, Scope},
    error::ExecutionError,
    execution::{application::ApplicationDefinition, failure::WakeToken, timing::Clock},
    time::{ClockSample, ExecutionEpoch},
};
#[cfg(feature = "output-observation")]
use std::time::Instant;

use std::sync::{Arc, OnceLock};

/// Clock source consumed once when a complete deployment registers.
pub trait DeploymentClock {
    /// Worker and input clock after registration.
    type Clock: HostedClock;
    /// Bind the prepared epoch and retain any execution guard until all workers join.
    fn into_clock(
        self,
        epoch: ExecutionEpoch,
        failure: &Arc<OnceLock<ExecutionError>>,
    ) -> Result<(Self::Clock, <Self::Clock as HostedClock>::Run), ExecutionError>;
}

impl DeploymentClock for NativeClock<()> {
    type Clock = NativeClock;
    fn into_clock(
        self,
        epoch: ExecutionEpoch,
        _: &Arc<OnceLock<ExecutionError>>,
    ) -> Result<(NativeClock, ()), ExecutionError> {
        Ok((self.bind(epoch), ()))
    }
}

#[cfg(feature = "manual-clock")]
impl DeploymentClock for crate::ManualClockRegistration {
    type Clock = crate::ManualClockSource;
    fn into_clock(
        self,
        epoch: ExecutionEpoch,
        failure: &Arc<OnceLock<ExecutionError>>,
    ) -> Result<(Self::Clock, Option<Self>), ExecutionError> {
        let clock = self.bind(epoch, failure.clone())?;
        Ok((clock, Some(self)))
    }
}

/// One scheduler wait. The signal token predates the clock sample.
pub struct WorkerWait<'a> {
    /// Wake endpoint shared with ingress and deployment control.
    pub(super) signal: &'a HostedSignal,
    /// Token captured before the scheduler turn.
    pub(super) observed: WakeToken,
    /// Earliest physical release reported by the scheduler.
    pub(super) release: Option<ClockSample>,
    /// Worker diagnostics for native sleep and wake events.
    pub(super) scope: Scope<'a>,
}

/// Clock operations that depend on hosted worker signals.
pub trait HostedClock: Clock + Clone + Send + 'static {
    /// Timeline ownership retained until all workers join.
    type Run: Default;
    /// Return the execution identity before application setup.
    fn epoch(&self) -> ExecutionEpoch;
    /// Register worker wake endpoints before launch.
    fn attach(run: &Self::Run, signals: &[HostedSignal]) -> Result<(), ExecutionError>;
    /// Configure the worker copy after the input producer receives its own clock.
    fn prepare_worker<D: ApplicationDefinition>(&mut self) {}
    #[cfg(feature = "output-observation")]
    /// Return the native origin for observers that use host time.
    fn observation_origin(&self) -> Option<Instant>;
    #[cfg(feature = "output-observation")]
    /// Time representation for pending observation requests.
    type Deadline;
    #[cfg(feature = "output-observation")]
    /// Select a deadline in this clock's time domain.
    fn observation_deadline(
        &self,
        output: &super::OutputService,
        requested: Option<Instant>,
    ) -> Option<Self::Deadline>;

    /// Wait for physical release or a worker notification.
    #[cfg(not(feature = "output-observation"))]
    fn wait(&self, wait: WorkerWait<'_>) -> Result<(), ExecutionError>;

    /// Include the pending observation when selecting the earliest wake deadline.
    #[cfg(feature = "output-observation")]
    fn wait(
        &self,
        wait: WorkerWait<'_>,
        requested: Option<Self::Deadline>,
    ) -> Result<(), ExecutionError>;
}

impl HostedClock for NativeClock {
    type Run = ();
    fn epoch(&self) -> ExecutionEpoch {
        self.epoch()
    }
    fn attach(_: &(), _: &[HostedSignal]) -> Result<(), ExecutionError> {
        Ok(())
    }
    #[cfg(feature = "output-observation")]
    fn observation_origin(&self) -> Option<Instant> {
        Some(self.origin())
    }
    #[cfg(feature = "output-observation")]
    type Deadline = Instant;
    #[cfg(feature = "output-observation")]
    fn observation_deadline(
        &self,
        _: &super::OutputService,
        requested: Option<Instant>,
    ) -> Option<Instant> {
        requested
    }
    /// Wait on the host signal until the earliest native deadline.
    fn wait(
        &self,
        wait: WorkerWait<'_>,
        #[cfg(feature = "output-observation")] requested: Option<Self::Deadline>,
    ) -> Result<(), ExecutionError> {
        let deadline = wait
            .release
            .map(|release| self.deadline(release))
            .transpose()?;
        #[cfg(feature = "output-observation")]
        let deadline = requested.into_iter().chain(deadline).min();
        wait.scope.record(Event::Lifecycle("worker_wait"));
        wait.signal.wait(wait.observed, deadline);
        #[cfg(feature = "output-observation")]
        if requested.is_some_and(|at| at <= Instant::now()) {
            wait.signal.publish();
        }
        wait.scope.record(Event::Lifecycle("worker_wake"));
        Ok(())
    }
}

#[cfg(feature = "manual-clock")]
impl HostedClock for crate::ManualClockSource {
    type Run = Option<crate::ManualClockRegistration>;
    fn epoch(&self) -> ExecutionEpoch {
        self.epoch()
    }
    fn attach(run: &Self::Run, signals: &[HostedSignal]) -> Result<(), ExecutionError> {
        run.as_ref()
            .ok_or(ExecutionError::StaleIdentity)?
            .attach(signals)
    }
    fn prepare_worker<D: ApplicationDefinition>(&mut self) {
        self.refresh_routes = clock_drives_route_progress::<D>();
    }
    #[cfg(feature = "output-observation")]
    fn observation_origin(&self) -> Option<Instant> {
        None
    }
    #[cfg(feature = "output-observation")]
    type Deadline = std::time::Duration;
    #[cfg(feature = "output-observation")]
    fn observation_deadline(
        &self,
        output: &super::OutputService,
        _: Option<Instant>,
    ) -> Option<Self::Deadline> {
        output
            .as_ref()
            .and_then(|service| service.manual_deadline(self.last_sample()))
    }
    /// Register the next release, route or observation deadline with the manual clock.
    fn wait(
        &self,
        wait: WorkerWait<'_>,
        #[cfg(feature = "output-observation")] requested: Option<Self::Deadline>,
    ) -> Result<(), ExecutionError> {
        let sampled = self.last_sample();
        if wait
            .release
            .is_some_and(|sample| sample.epoch != self.epoch())
        {
            return Err(ExecutionError::Timing);
        }
        let release = wait.release.map(|sample| sample.elapsed);
        let progress = self
            .refresh_routes
            .then(|| sampled + std::time::Duration::from_nanos(1));
        let deadline = release.into_iter().chain(progress).min();
        #[cfg(feature = "output-observation")]
        let deadline = requested.into_iter().chain(deadline).min();
        self.wait_for_advance(wait.signal, wait.observed, deadline);
        Ok(())
    }
}
/// An idle logical sender must refresh its lower bound when external time can advance it.
#[cfg(feature = "manual-clock")]
fn clock_drives_route_progress<D: ApplicationDefinition>() -> bool {
    use boomerang_runtime_types::image::{ActionTiming, RouteDirection, TimingDomain};
    let image = D::schedule();
    let enclave = image.enclave();
    enclave.routes().iter().any(|(route, row)| {
        row.direction() == RouteDirection::Outbound
            && row.timing_domain() == TimingDomain::Logical
            && (image.route_actions(route).iter().any(|&key| {
                matches!(
                    enclave.actions()[key].timing(),
                    ActionTiming::Standard {
                        domain: TimingDomain::Physical,
                        ..
                    }
                )
            }) || image
                .route_upstream(route)
                .iter()
                .any(|&key| enclave.routes()[key].timing_domain() == TimingDomain::Physical)
                || image
                    .route_schedule()
                    .is_some_and(|schedule| schedule.routes[route].shutdown))
    })
}
