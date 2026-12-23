#![doc = include_str!("../README.md")]
#![no_std]
#![forbid(unsafe_code)]
#![deny(clippy::missing_docs_in_private_items)]

//!
//! ## Feature flags
#![doc = document_features::document_features!()]

/// Converts between execution time and Embassy ticks.
mod clock;
mod deployment;
mod ingress;
mod leases;
/// Drives an application from an Embassy task.
mod runner;
/// Retains failures and wakes the runner across critical sections.
mod signal;

pub use clock::EmbassyClock;
pub use deployment::EmbassyDeployment;
pub use ingress::{RouteDestination, SharedIngress, SharedIngressBacking};
pub use leases::{EmbassyLeaseBacking, EmbassyLeasePool, EmbassyLeaseStorage, EmbassyPayloadLease};
pub use runner::run;
pub use signal::EmbassySignal;
