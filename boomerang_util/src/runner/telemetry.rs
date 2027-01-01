//! Attach a single source to a runtime-compiled application.
use crate::{RunnerDiagnostics, RunnerOptions};
use anyhow::Result;
use boomerang::CompiledApplication;
use boomerang_telemetry::{SourceIdentity, SourceRole};

/// Identify the live artifact by its executable and topology name.
pub(super) fn attach(
    options: RunnerOptions,
    mut application: CompiledApplication,
) -> Result<(CompiledApplication, RunnerDiagnostics)> {
    let diagnostics = options.start_with_telemetry(
        || {
            let mut hash = blake3::Hasher::new();
            hash.update_reader(std::fs::File::open(std::env::current_exe()?)?)?;
            hash.update(application.topology().application_id().as_str().as_bytes());
            Ok(*hash.finalize().as_bytes())
        },
        "host",
        u64::from(std::process::id()),
        [SourceIdentity {
            role: SourceRole::Standalone,
            federate_id: None,
            enclave_id: None,
        }],
    )?;
    if let Some([handle]) = diagnostics.observation_handles()? {
        application.observe(handle)?;
    }
    Ok((application, diagnostics))
}

#[cfg(test)]
mod tests;
