//! State transitions for one Enclave, under one machine mutation owner.
//!
//! [`machine`] coordinates the other modules through bounded work units.
//! [`admission`] makes native input reservations visible before timestamp sampling.
//! [`work`] holds logical events and per-domain state; [`modes`] maintains reset and history semantics.
//! [`effects`] accounts for declared external outcomes separately from logical work.
//! [`progress`] proves which work can no longer arrive or remain unfinished through a bound.
//! [`lifecycle`] defines stop requests and the stages that drain owned work.
//!
//! This layer produces dispatch, release, and wait transitions.
//! The execution driver handles application callbacks and payload destruction after scheduler mutation returns.
//! A completed callback returns a report to the same machine owner before its invocation ceases to be accountable.
//!
//! Application declarations name reactors, reactions, ports, actions, and modes.
//! The checked image gives those concepts typed identities and compiled relationships.
//! This layer turns action deliveries and port publications into eligible reaction invocations while bindings retain application objects.
pub mod machine;
pub mod work;

pub mod modes;

pub mod admission;
pub mod progress;

pub mod routes;

/// Direct and selected deferred effect accounting.
pub mod effects;

/// Authorized local stop policy and lifecycle state.
pub mod lifecycle;
