//! Application and deployment contracts through the hosted adapter's public interfaces.
//!
//! These suites share the library's private test support and native harness.
//! Protocol-specific tests remain beside their implementation modules.
//! The allocation suite remains a separate Cargo test target with its own global allocator.

mod application;
mod deployment;
