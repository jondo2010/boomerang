//! Concrete platform types measured by post-link inspection.
use boomerang_runtime::{
    error::ExecutionError,
    execution::{
        failure::{DeterministicSignal, FailureSignal, WaitRegistration, WakeToken},
        timing::Clock,
    },
    time::ClockSample,
};

pub struct ProbeClock {
    #[cfg(feature = "oversized-clock")]
    _bytes: [u8; 32768],
}

impl Clock for ProbeClock {
    fn sample(&mut self) -> Result<ClockSample, ExecutionError> {
        Err(ExecutionError::Timing)
    }
}

pub struct ProbeSignal {
    retained: DeterministicSignal,
    #[cfg(feature = "oversized-signal")]
    _bytes: [u8; 32768],
}

impl FailureSignal for ProbeSignal {
    fn latch(&self, error: ExecutionError) {
        self.retained.latch(error);
    }
    fn failure(&self) -> Option<ExecutionError> {
        self.retained.failure()
    }
    fn token(&self) -> WakeToken {
        self.retained.token()
    }
    fn publish(&self) {
        self.retained.publish();
    }
    fn register(&self, observed: WakeToken) -> WaitRegistration {
        self.retained.register(observed)
    }
    fn take_wake(&self) -> bool {
        self.retained.take_wake()
    }
}

impl ProbeClock {
    pub fn new() -> Self {
        Self {
            #[cfg(feature = "oversized-clock")]
            _bytes: [0; 32768],
        }
    }
}
impl ProbeSignal {
    pub fn new() -> Self {
        Self {
            retained: DeterministicSignal::default(),
            #[cfg(feature = "oversized-signal")]
            _bytes: [0; 32768],
        }
    }
}
