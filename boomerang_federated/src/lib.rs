#![doc=include_str!("../README.md")]
#![cfg_attr(not(any(test, feature = "conformance")), no_std)]
#![deny(unsafe_code)]
#![deny(clippy::all, clippy::missing_docs_in_private_items)]

//!
//! ## Feature flags
#![doc = document_features::document_features!()]

pub mod protocol;
pub mod reports;

pub use protocol::{WireDelay, WireTag};

/// Portable semantic coordination oracle for conformance traces.
///
/// This test-support API is excluded from normal portable execution. Coordination projections
/// enable the `conformance` feature in their development dependencies to run shared vectors.
#[cfg(any(test, feature = "conformance"))]
pub mod conformance;

/// Canonical bounded frames and exact closed-world peer admission.
pub mod wire;

/// Bounded FIFO admission and direction rules for reliable ordered channels.
pub mod channel;
