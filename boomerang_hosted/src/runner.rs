//! Caller-thread execution through the shared application contract.
//!
//! [`run`] advances an application whose clock is [`NativeClock`].
//! It preserves the production driver's terminal result and retained wait registration.
//! A physical-time wait blocks this thread only when no other prerequisite remains.
//! Input, capacity, effect, and lifecycle waits return to application wiring.
//! The runner owns no worker threads or application resources.

use crate::NativeClock;
use boomerang_runtime::{
    error::ExecutionError,
    execution::{application::Application, driver::DriverStep, failure::WaitRegistration},
    sched::machine::{Terminal, WaitSet},
};

/// A synchronous run ends with retained termination or an unresolved prerequisite.
#[derive(Debug)]
pub enum RunOutcome {
    /// The caller must resolve a prerequisite before another run.
    Pending {
        /// Scheduler or invocation prerequisites retained without reinterpretation.
        wait: WaitSet,
        /// Wake-registration evidence returned by the production driver.
        registration: WaitRegistration,
    },
    /// The machine's actual retained termination classification.
    Terminal(#[doc = "Original terminal result."] Terminal),
}

/// Run bounded production turns on the calling thread until termination or an unresolved wait.
///
/// `application` remains caller-owned and retains its machine, bindings, signal, and clock across calls.
/// A physical release blocks this thread only when no other prerequisite remains.
/// [`RunOutcome::Pending`] returns the driver's wait set and registration for application wiring to resolve before the next call.
/// The runner creates no worker or deployment owner.
///
/// # Errors
///
/// Returns the original error from application stepping or the native physical wait.
/// Application stepping retains its failure evidence through the shared driver contract.
pub fn run(
    application: &mut impl Application<Clock = NativeClock>,
) -> Result<RunOutcome, ExecutionError> {
    loop {
        match application.step()? {
            DriverStep::Continue => {}
            DriverStep::Terminal(result) => return Ok(RunOutcome::Terminal(result)),
            DriverStep::Pending { wait, registration } => {
                if registration == WaitRegistration::Ready {
                    continue;
                }
                if let Some(release) = physical_release(&wait).filter(|_| !wait.input) {
                    application
                        .clock()
                        .wait_in(release, application.diagnostic_scope())?;
                    continue;
                }
                return Ok(RunOutcome::Pending { wait, registration });
            }
        }
    }
}

/// A retained ticket can wait for its own release. The caller handles input readiness.
/// A native inbox can stop accepting input before a pending timer expires.
pub(crate) fn physical_release(wait: &WaitSet) -> Option<boomerang_runtime::time::ClockSample> {
    wait.physical_release
        .filter(|_| !wait.routes && !wait.capacity && !wait.effects && !wait.lifecycle)
}
