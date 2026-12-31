#![doc = include_str!("../README.md")]

mod compare;
pub use boomerang_replay::evidence::ComparisonOutcome;
mod format;
mod read;
pub use read::Reader;
mod write;

/// Hosted storage for persistent Boomerang recordings.
pub struct Mcap;
