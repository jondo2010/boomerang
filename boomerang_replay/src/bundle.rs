//! Typed scenario settings and descriptive build information.
use super::*;
use boomerang_codec::{decode, encode, schema};
use evidence::OverrideEvidence;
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
    /// Preserve interleaving for cross-stream validation of eager copies.
    pub(crate) order: Vec<StreamIndex>,
    /// External storage event that ended the execution.
    pub(crate) storage_stop: Option<streaming::StoragePressure>,
    /// Stream membership validated by the storage adapter.
    pub(crate) profiles: streaming::Profiles,
    /// BLAKE3 digest of the immediate source file.
    pub(crate) parent: Option<[u8; 32]>,
    /// Explicit change made during this execution.
    pub(crate) change: Option<OverrideEvidence>,
    /// Application-owned settings.
    pub(crate) configuration: C,
    /// Typed stream histories.
    pub(crate) history: Recording,
    /// Original capture environment.
    pub(crate) provenance: Provenance,
}

impl<C> RecordingBundle<C> {
    /// External cause of an orderly storage stop, if present.
    pub fn storage_stop(&self) -> Option<streaming::StoragePressure> {
        self.storage_stop
    }
    /// Recorded profile names and their stream membership.
    pub fn profiles(&self) -> &streaming::Profiles {
        &self.profiles
    }
    /// Associate settings with the results of a run.
    pub fn new(configuration: C, history: Recording) -> Self {
        Self {
            order: Vec::new(),
            storage_stop: None,
            profiles: Vec::new(),
            parent: None,
            change: None,
            configuration,
            history,
            provenance: Provenance::current(),
        }
    }
    /// Emit payload-free diagnostics for a successful storage operation.
    #[cfg(feature = "hosted-tracing")]
    #[doc(hidden)]
    pub fn trace_summary(&self, operation: &str, path: &std::path::Path, bytes: Option<u64>) {
        if !tracing::enabled!(target: "boomerang::replay", tracing::Level::INFO) {
            return;
        }
        let history = self.history();
        let (Some(end), Some(bindings)) = (history.end, &history.bindings) else {
            return;
        };
        let kind = match end {
            End::Scenario(_) => "scenario",
            End::Execution(..) => "execution",
        };
        let parent = self
            .parent
            .map(|digest| blake3::Hash::from(digest).to_hex());
        tracing::info!(target: "boomerang::replay", %operation, path = %path.display(), bytes,
            %kind, streams = history.index.len(), horizon = %end.boundary(),
            topology = self.provenance.topology.as_deref(),
            parent = parent.as_ref().map(|hex| &hex[..12]),
            has_override = self.change.is_some(), "Recording");
        for (point, &index) in &history.index {
            let Some(binding) = bindings.get(index) else {
                continue;
            };
            let data = &history.streams[index].1;
            let role = match point {
                ObservationPoint::Delivery(_) => "input",
                ObservationPoint::Publication(_) => "output",
            };
            tracing::info!(target: "boomerang::replay", %operation, %role, endpoint = %point.port(),
                schema = %binding.key, count = data.count(),
                first = data.occurrence(0).map(|(tag, _)| tracing::field::display(tag)),
                last = data.last_tag().map(tracing::field::display), "Stream");
        }
    }

    /// Record one explicit configuration change for this execution.
    pub fn with_override<T: Facet<'static>>(mut self, value: &T) -> Result<Self> {
        ensure!(
            self.history.scenario_horizon().is_none(),
            "scenario cannot have an override"
        );
        ensure!(self.change.is_none(), "duplicate override");
        self.change = Some(OverrideEvidence {
            schema: schema::<T>()?.into(),
            payload: encode(value)?,
        });
        Ok(self)
    }

    /// Decode the explicit change after checking its full wire schema.
    pub fn recorded_override<T: Facet<'static>>(&self) -> Result<Option<T>> {
        let Some(change) = &self.change else {
            return Ok(None);
        };
        ensure!(
            change.schema == schema::<T>()?.into(),
            "incompatible override schema"
        );
        decode(&change.payload)
            .context("corrupt override payload")
            .map(Some)
    }

    /// Borrow the encoded override for a storage adapter.
    pub fn override_evidence(&self) -> Option<&OverrideEvidence> {
        self.change.as_ref()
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

impl Provenance {
    /// Capture the current build environment.
    pub(crate) fn current() -> Self {
        Provenance {
            revision: None,
            build: env!("CARGO_PKG_VERSION").into(),
            target: std::env::consts::ARCH.into(),
            platform: std::env::consts::OS.into(),
            topology: None,
        }
    }
}
