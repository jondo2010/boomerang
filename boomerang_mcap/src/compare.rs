//! Compare independently validated recordings.

use crate::{ComparisonOutcome, Mcap};
use anyhow::{ensure, Context, Result};
use boomerang_replay::evidence::Encoded;
use std::path::Path;

impl Mcap {
    /// Compare complete encoded evidence without application declarations.
    ///
    /// Invalid or incompatible recordings return an error. Differing streams require
    /// a second pass over both paths with unchanged file contents.
    pub fn compare(
        reference: impl AsRef<Path>,
        candidate: impl AsRef<Path>,
    ) -> Result<ComparisonOutcome> {
        let (reference, candidate) = (reference.as_ref(), candidate.as_ref());
        let (mut expected, reference_digest) = scan(reference, &[])?;
        let (mut actual, candidate_digest) = scan(candidate, &[])?;
        let retain = expected.differing(&actual)?;
        if !retain.is_empty() {
            expected = reread(reference, &retain, reference_digest)?;
            actual = reread(candidate, &retain, candidate_digest)?;
        }
        expected.compare(&actual)
    }
}

/// Identify the input path for both I/O and validation errors.
fn scan(path: &Path, retain: &[usize]) -> Result<(Encoded, [u8; 32])> {
    Mcap::open(path)
        .and_then(|reader| reader.scan(retain))
        .with_context(|| format!("cannot read recording {}", path.display()))
}

/// Only release diagnostic histories from the original file contents.
fn reread(path: &Path, retain: &[usize], digest: [u8; 32]) -> Result<Encoded> {
    let (evidence, current) = scan(path, retain)?;
    ensure!(
        current == digest,
        "{} changed between passes",
        path.display()
    );
    Ok(evidence)
}

/// Replacing only the parent attachment preserves logical equivalence but changes file identity.
#[test]
fn changed_between_passes() -> anyhow::Result<()> {
    use boomerang_replay::{Recording, RecordingBundle, Streams};
    use boomerang_runtime::{sched::machine::Terminal, time::Tag};

    let mut recorder = Recording::persistent()
        .finish()
        .resolve(&Streams::default(), None, |_, _| Ok(()))?
        .bind(&Default::default())?;
    recorder.end(Terminal::Idle, Some(Tag::ZERO));
    let bundle = RecordingBundle::new(1u32, recorder.seal()?);
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("changed.mcap");
    Mcap::write(&path, &bundle)?;
    let (_, digest) = scan(&path, &[])?;
    Mcap::write(&path, &bundle.with_parent(digest))?;
    let error = reread(&path, &[], digest).err().unwrap();
    let message = format!("{error:#}");
    assert!(
        message.contains("changed between passes") && message.contains(&path.display().to_string()),
        "{message}"
    );
    Ok(())
}
