//! Typed scenario settings and descriptive build information.
use super::*;
use facet::Facet;

/// Available source information. Compatibility depends on declared schemas.
#[derive(Clone, Debug, Facet, PartialEq)]
pub struct Provenance {
    /// Application source revision if supplied.
    pub revision: Option<String>,
    /// Recording library release.
    pub build: String,
    /// Processor architecture.
    pub target: String,
    /// Operating system.
    pub platform: String,
    /// Optional original topology identifier.
    pub topology: Option<String>,
}

/// A sealed history and the settings that produced it.
pub struct RecordingBundle<C> {
    /// BLAKE3 digest of the immediate source file.
    pub(crate) parent: Option<[u8; 32]>,
    /// Application-owned settings.
    pub(crate) configuration: C,
    /// Typed stream histories.
    pub(crate) history: Recording,
    /// Original capture environment.
    pub(crate) provenance: Provenance,
}

impl<C> RecordingBundle<C> {
    /// Associate settings with the results of a run.
    pub fn new(configuration: C, history: Recording) -> Self {
        Self {
            parent: None,
            configuration,
            history,
            provenance: Provenance {
                revision: None,
                build: env!("CARGO_PKG_VERSION").into(),
                target: std::env::consts::ARCH.into(),
                platform: std::env::consts::OS.into(),
                topology: None,
            },
        }
    }
    /// Set the BLAKE3 digest of the complete immediate source file.
    pub fn with_parent(mut self, digest: [u8; 32]) -> Self {
        self.parent = Some(digest);
        self
    }

    /// Return the immediate source file digest, if supplied.
    pub fn parent_digest(&self) -> Option<[u8; 32]> {
        self.parent
    }

    /// Identify the source topology and optional application revision for diagnostics.
    pub fn with_source(mut self, topology: impl Into<String>, revision: Option<String>) -> Self {
        self.provenance.topology = Some(topology.into());
        self.provenance.revision = revision;
        self
    }
    /// Read the original scenario settings.
    pub fn configuration(&self) -> &C {
        &self.configuration
    }
    /// Borrow the typed evidence for playback or comparison.
    pub fn history(&self) -> &Recording {
        &self.history
    }
    /// Inspect the original capture environment.
    pub fn provenance(&self) -> &Provenance {
        &self.provenance
    }
}
