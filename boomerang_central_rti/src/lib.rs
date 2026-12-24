#![deny(clippy::missing_docs_in_private_items)]
#![doc=include_str!("../README.md")]
#![deny(unsafe_code)]
#![deny(clippy::all)]
#![warn(missing_docs)]

//!
//! ## Feature flags
#![doc = document_features::document_features!()]

/// Image-backed compiled coordination over ordered transport interfaces.
pub mod compiled;
/// Shared pure wire tag and delay primitives.
pub use boomerang_federated::protocol;
pub use boomerang_federated::{WireDelay, WireTag};
