#![doc = include_str!("../README.md")]

mod compare;
pub use boomerang_replay::evidence::{
    ComparisonOutcome, EvidenceGaps, Inspection, InspectionEnd, StreamInfo,
};
pub use boomerang_runtime::time::Tag;
mod format;
mod read;
pub use read::{FileInspection, Reader};
mod write;

/// Hosted storage for persistent Boomerang recordings.
pub struct Mcap;
