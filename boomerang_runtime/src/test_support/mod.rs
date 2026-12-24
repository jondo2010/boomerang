//! Shared checked image declarations for the crate's unit tests.
//!
//! These fixtures define topology and policy inputs without importing the legacy runtime's execution helpers.
//! Tests construct the production machine, storage, and binding interfaces directly.
//! Keeping declarations separate lets work, timing, modal, and progress tests reuse the same expected scheduling relationships.
pub mod images;
pub mod modal_images;
