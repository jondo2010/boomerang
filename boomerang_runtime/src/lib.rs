#![no_std]
#![doc = include_str!("../README.md")]
#![deny(missing_docs, clippy::missing_docs_in_private_items)]
//!
//! ## Feature flags
#![doc = document_features::document_features!()]

#[cfg(any(test, feature = "telemetry"))]
extern crate std;
pub mod diagnostics;
pub mod error;
pub mod storage;
pub mod time;

pub mod execution;

#[cfg(test)]
mod test_support;

pub mod sched;
pub mod telemetry;
