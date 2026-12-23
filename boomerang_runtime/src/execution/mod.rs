//! The boundary between scheduler decisions and application or platform code.
//!
//! The scheduler returns owned work to this layer instead of calling application code during state mutation.
//! [`setup`] validates the local image, binding kinds, and execution profile before machine construction.
//! [`invocation`] defines the ticket and command report that cross the boundary.
//! [`timing`] selects callback entry from physical release and start-deadline evidence.
//! [`driver`] connects these operations into a nonblocking execution loop.
//!
//! [`failure`] supplies retained failure and wake evidence for that loop.
//! A platform binding supplies its clock, payload access, device behavior, and waiting mechanism.
//! The scheduler keeps responsibility for work selection, actual outcome accounting, and completion evidence.
//!
//! The application-facing boundary is a reactor reaction, not a call to a scheduler helper.
//! Compiled binding slots connect typed reaction and state identities to concrete application code.
//! The same local machine protocol can sit beneath native execution or a separately selected simulation integration.
pub mod setup;

/// Public control boundary for caller-owned application adapters.
pub mod application;

/// Shared deployment startup, stop decisions, and verified member retirement.
pub mod deployment;

/// Physical release and start-deadline invocation binding.
pub mod timing;

/// Invocation ownership and bounded command reports.
pub mod invocation;

/// A deterministic nonblocking platform driver.
pub mod driver;
/// First-cause failure signals and retained platform wakes.
pub mod failure;

pub mod context;

/// Owned typed input rejection for caller-owned between-turn submission.
pub mod input;

/// Bounded typed ingress outside worker-owned callback storage.
pub mod ingress;
