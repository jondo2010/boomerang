//! Host inspection of target measurements and linked memory use.
//!
//! Layout budgets cover fixed application storage and explicit invocation temporaries.
//! They do not establish a total stack bound.
mod inspect;
pub use inspect::inspect_artifact;
use serde::Serialize;
use std::collections::BTreeMap;

/// Signature at the start of each linked resource record.
pub(crate) const MAGIC: u64 = 0x424f4f4d52455331;
/// Version of the JSON report that the command prints.
pub(crate) const REPORT_SCHEMA_VERSION: u64 = 1;
/// Supported version of the record in the target binary.
pub(crate) const RECORD_VERSION: u64 = 0;
/// Number of 64-bit words in each record.
pub(crate) const WORDS: usize = 43;
/// Resource section name in ELF artifacts.
pub(crate) const SECTION: &str = ".boomerang.resources";
/// Resource section name in Mach-O artifacts.
pub(crate) const MACH_SECTION: &str = "__bg_resources";
/// Target layouts in record order.
pub(crate) const MEASUREMENTS: [&str; 12] = [
    "state",
    "payload",
    "scheduler",
    "admission",
    "callback_commands",
    "staging",
    "invocation_frame",
    "outputs",
    "clock",
    "signal",
    "application",
    "bindings",
];
/// Compiler decisions in record order.
pub(crate) const SELECTIONS: [&str; 13] = [
    "callback_abi",
    "reactors",
    "actions",
    "ports",
    "modes",
    "scopes",
    "reactions",
    "events",
    "payload_slots",
    "callback_commands",
    "machine_commands",
    "admissions",
    "active_invocations",
];

/// An explicit board memory region, in target address units of bytes.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct MemoryRegion {
    /// First byte address in this region.
    pub start: u64,
    /// Length in bytes.
    pub size: u64,
}
/// Board memory policy. Empty maps leave physical memory bounds unchecked.
#[derive(Clone, Debug, Default, Serialize)]
pub struct MemoryRegions {
    /// Regions available for the load image.
    pub flash: Vec<MemoryRegion>,
    /// Regions available for live data.
    pub ram: Vec<MemoryRegion>,
}
/// Target storage bytes and alignment. Outputs sum separate live slots.
#[derive(Debug, Serialize)]
pub struct Layout {
    /// Storage size in bytes.
    pub bytes: u64,
    /// Required address alignment in bytes.
    pub align: u64,
}
/// One generated application type, independent of its number of deployed instances.
#[derive(Debug, Serialize)]
pub struct ApplicationResources {
    /// Declared limits by resource name.
    pub budgets: BTreeMap<&'static str, u64>,
    /// Capacity and ABI values selected by the compiler.
    pub selections: BTreeMap<&'static str, u64>,
    /// Storage measurements from the target compiler.
    pub layouts: BTreeMap<&'static str, Layout>,
    /// Temporary storage for one invocation, in bytes.
    pub scratch_bytes: u64,
}
/// Linked ELF load bytes and virtual RAM occupancy, including zero-filled storage.
#[derive(Debug, Serialize)]
pub struct MemoryUsage {
    /// Board ranges used for this inspection.
    pub regions: MemoryRegions,
    /// Bytes assigned to explicit flash regions; absent without a memory map.
    pub flash_bytes: Option<u64>,
    /// Bytes assigned to explicit RAM regions; absent without a memory map.
    pub ram_bytes: Option<u64>,
    /// True if the inspection checked physical address limits.
    pub bounds_checked: bool,
}
/// Post-link results. A failed budget check still produces a complete manifest.
#[derive(Debug, Serialize)]
pub struct ResourceManifest {
    /// Version of the report format.
    pub schema_version: u64,
    /// Object format of the inspected artifact.
    pub format: &'static str,
    /// One entry per application record in the artifact.
    pub applications: Vec<ApplicationResources>,
    /// Absent for hosted formats without embedded memory accounting.
    pub memory: Option<MemoryUsage>,
    /// Fixed layouts do not prove callback, interrupt, executor, or total stack depth.
    pub stack_bound_proven: bool,
    /// True when every requested check passes; inspect the explicit coverage fields.
    pub passed: bool,
    /// Reasons that requested resource checks failed.
    pub violations: Vec<String>,
}

/// Invalid artifacts and invalid inspection policy produce no resource claims.
#[derive(Debug)]
pub struct InspectionError(pub(crate) String);
impl std::fmt::Display for InspectionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for InspectionError {}
/// Build an inspection error without issuing a partial report.
fn invalid(message: impl Into<String>) -> InspectionError {
    InspectionError(message.into())
}

#[cfg(test)]
mod tests;
