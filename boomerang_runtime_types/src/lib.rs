#![no_std]
#![deny(clippy::missing_docs_in_private_items)]
#![doc = include_str!("../README.md")]

//!
//! ## Feature flags
#![doc = document_features::document_features!()]

#[cfg(any(test, feature = "hosted-observation"))]
extern crate std;

pub mod effects;
pub mod image;

/// Target-safe component compatibility values.
pub mod binding;

pub mod observation;
pub mod time;
