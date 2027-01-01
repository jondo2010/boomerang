//! Payload-free metadata for independent recording inspection.
use super::*;
use tinymap::Key;

/// Effective execution boundary or exclusive authored horizon.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum InspectionEnd {
    /// Graceful shutdown completed.
    Graceful(Tag),
    /// Execution reached stable idle.
    Idle(Tag),
    /// Authored inputs cover tags strictly before this horizon.
    Scenario(Tag),
}

/// Metadata for one occurrence in stream order.
pub struct OccurrenceInfo {
    /// Logical time including the microstep.
    pub tag: Tag,
    /// Zero-based position at this tag.
    pub ordinal: u64,
    /// Encoded payload length without the envelope.
    pub bytes: usize,
}

/// A manifest channel and its verified coverage.
pub struct StreamInfo {
    /// Identity, contract and encoding.
    pub channel: Channel,
    /// Verified number of occurrences.
    pub count: u64,
    /// BLAKE3 digest of channel identity and ordered envelopes.
    pub digest: Vec<u8>,
    /// Earliest occurrence, absent for silent channels.
    pub first: Option<Tag>,
    /// Latest occurrence, absent for silent channels.
    pub last: Option<Tag>,
    /// Details only for channels selected by path.
    pub occurrences: Option<Vec<OccurrenceInfo>>,
}

/// Logical evidence after full validation without application declarations.
pub struct Inspection {
    /// Source environment.
    pub provenance: Provenance,
    /// Wire identity of the configuration.
    pub configuration_schema: u64,
    /// Immediate source recording digest.
    pub parent: Option<[u8; 32]>,
    /// Wire identity of an explicit configuration change.
    pub override_schema: Option<u64>,
    /// Validated reference graph when present.
    pub dependencies: Option<Box<DependencySummary>>,
    /// Termination or exclusive scenario horizon.
    pub end: InspectionEnd,
    /// All channels in manifest order, including silent channels.
    pub streams: Vec<StreamInfo>,
}

/// Collect metadata while validating every channel.
pub struct Inspect {
    /// Shared logical checks.
    validation: Validation,
    /// Metadata from the manifest.
    provenance: Provenance,
    /// Configuration schema identifier.
    configuration_schema: u64,
    /// Partial ranges and selected occurrence details.
    streams: Vec<StreamInfo>,
}

impl Inspect {
    /// Select occurrence details by exact canonical port path.
    pub fn new(manifest: &Manifest, path: Option<&str>) -> Result<Self> {
        let validation = Validation::new(manifest)?;
        if let Some(path) = path {
            ensure!(
                manifest.streams.iter().any(|c| c.path == path),
                "unknown stream {path:?}"
            );
        }
        let streams = manifest
            .streams
            .iter()
            .map(|c| StreamInfo {
                channel: c.clone(),
                count: 0,
                digest: Vec::new(),
                first: None,
                last: None,
                occurrences: (path == Some(c.path.as_str())).then(Vec::new),
            })
            .collect();
        Ok(Self {
            validation,
            provenance: manifest.provenance.clone(),
            configuration_schema: manifest.schema.id,
            streams,
        })
    }

    /// Validate the envelope without retaining its payload.
    pub fn push(&mut self, event: Event<'_>) -> Result<()> {
        let i = self.validation.accept(event)?;
        let stream = &mut self.streams[i.index()];
        stream.first.get_or_insert(event.tag);
        stream.last = Some(event.tag);
        if let Some(events) = &mut stream.occurrences {
            events.push(OccurrenceInfo {
                tag: event.tag,
                ordinal: event.ordinal,
                bytes: event.payload.len(),
            });
        }
        Ok(())
    }

    /// Release metadata only after checking completion, dependencies and all digests.
    pub fn finish(
        mut self,
        completion: FinalEvidence,
        parent: Option<[u8; 32]>,
        change: Option<OverrideEvidence>,
        dependencies: Option<DependencyEvidence>,
    ) -> Result<Inspection> {
        ensure!(
            change.is_none() || matches!(completion, FinalEvidence::Execution(_)),
            "scenario cannot have an override"
        );
        let (history, summaries) = self.validation.finish_evidence(
            completion,
            parent,
            Recording::default(),
            dependencies,
        )?;
        for (stream, summary) in self.streams.iter_mut().zip(summaries) {
            stream.count = summary.count;
            stream.digest = summary.digest;
        }
        let end = match history.end.context("missing final evidence")? {
            End::Scenario(tag) => InspectionEnd::Scenario(tag),
            End::Execution(Terminal::Graceful, tag, _) => InspectionEnd::Graceful(tag),
            End::Execution(Terminal::Idle, tag, _) => InspectionEnd::Idle(tag),
            _ => anyhow::bail!("incomplete execution"),
        };
        Ok(Inspection {
            provenance: self.provenance,
            configuration_schema: self.configuration_schema,
            parent,
            override_schema: change.map(|o| o.schema.id),
            dependencies: history.dependencies,
            end,
            streams: self.streams,
        })
    }
}
