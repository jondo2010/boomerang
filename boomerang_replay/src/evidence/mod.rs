//! Versioned records shared by hosted storage adapters.
use super::*;
use boomerang_codec::{decode, encode, schema, Schema};
use facet::Facet;
use std::time::Duration;

mod preflight;
pub use preflight::{Preflight, Profile, Validated};
mod gaps;
pub use gaps::{EvidenceGap, EvidenceGaps};
mod dependencies;
pub use dependencies::DependencyEvidence;

/// Full logical time in the metadata records.
#[derive(Clone, Copy, Facet, PartialEq)]
pub struct Instant {
    /// Whole seconds since startup.
    seconds: u64,
    /// Fractional nanoseconds.
    nanos: u32,
    /// Logical step.
    microstep: u64,
}
impl From<Tag> for Instant {
    fn from(tag: Tag) -> Self {
        Self {
            seconds: tag.offset().as_secs(),
            nanos: tag.offset().subsec_nanos(),
            microstep: tag.microstep(),
        }
    }
}
impl TryFrom<Instant> for Tag {
    type Error = anyhow::Error;
    fn try_from(t: Instant) -> Result<Self> {
        ensure!(t.nanos < 1_000_000_000, "corrupt logical offset");
        Ok(Tag::new(Duration::new(t.seconds, t.nanos), t.microstep))
    }
}

/// Complete effective wire schema.
#[derive(Clone, Facet, PartialEq)]
pub struct Representation {
    /// Resolved Taxon identifier.
    pub id: u64,
    /// Machine-readable JSON schema.
    pub description: Vec<u8>,
    /// Canonical Postcard revision.
    pub encoding: u8,
}
impl From<Schema> for Representation {
    fn from(s: Schema) -> Self {
        Self {
            id: s.id,
            description: s.description,
            encoding: 1,
        }
    }
}

/// Stable channel identity independent of runtime storage.
#[derive(Clone, Facet, PartialEq)]
pub struct Channel {
    /// Canonical port path.
    pub path: String,
    /// True for input delivery and false for output publication.
    pub delivery: bool,
    /// Declared root contract.
    pub contract: String,
    /// Root contract revision.
    pub version: u64,
    /// Semantic payload key.
    pub key: String,
    /// Effective payload encoding.
    pub schema: Representation,
}
impl Channel {
    /// Describe a validated selection.
    pub(crate) fn new(point: &ObservationPoint, b: Binding) -> Result<Self> {
        Ok(Self {
            path: point.port().to_canonical_string(),
            delivery: matches!(point, ObservationPoint::Delivery(_)),
            contract: b.contract.0.into(),
            version: b.contract.1,
            key: b.key.into(),
            schema: (b.codec.schema)()?.into(),
        })
    }
    /// Resolve the canonical path and observation role.
    pub fn point(&self) -> Result<ObservationPoint> {
        let port = PortId::new(&self.path).context("corrupt recording path")?;
        Ok(if self.delivery {
            ObservationPoint::Delivery(port)
        } else {
            ObservationPoint::Publication(port)
        })
    }
}

/// Logical clock and exact selected stream set.
#[derive(Facet)]
pub struct Manifest {
    /// Metadata revision.
    pub version: u8,
    /// Logical clock domain.
    pub clock: String,
    /// Start at logical zero.
    pub start: Instant,
    /// Nanosecond origin for container timestamps.
    pub epoch: u64,
    /// Descriptive environment of the source run.
    pub provenance: Provenance,
    /// Schema for the configuration bytes.
    pub schema: Representation,
    /// Canonical settings.
    pub configuration: Vec<u8>,
    /// Channels in stable observation order.
    pub streams: Vec<Channel>,
}

/// Final evidence for one channel at its manifest position.
#[derive(Facet, PartialEq)]
pub struct Summary {
    /// Number of accepted occurrences.
    pub count: u64,
    /// Last covered logical instant, even in silence.
    pub horizon: Instant,
    /// BLAKE3 over channel identity and ordered envelopes.
    pub digest: Vec<u8>,
}

/// Ordered graceful stop intent.
#[derive(Facet)]
pub struct Request {
    /// Acceptance tag.
    pub tag: Instant,
    /// Whole seconds of delay.
    pub seconds: u64,
    /// Additional nanoseconds.
    pub nanos: u32,
}

/// Final evidence for the whole selection.
#[derive(Facet)]
pub struct Completion {
    /// Graceful shutdown or idle termination.
    pub graceful: bool,
    /// Common effective terminal tag.
    pub boundary: Instant,
    /// Application requests in acceptance order.
    pub requests: Vec<Request>,
    /// One summary per manifest channel.
    pub streams: Vec<Summary>,
}

/// Complete authored input coverage without execution evidence.
#[derive(Facet)]
pub struct ScenarioCompletion {
    /// Exclusive logical horizon.
    pub horizon: Instant,
    /// One summary per selected delivery, including silence.
    pub streams: Vec<Summary>,
}

/// The adapter identifies the kind separately from its canonical bytes.
pub enum FinalEvidence {
    /// Termination of a recorded execution.
    Execution(Completion),
    /// Authored input coverage.
    Scenario(ScenarioCompletion),
}

/// Check every selected point, including those with no events.
fn check_scenario(
    index: &BTreeMap<ObservationPoint, StreamIndex>,
    parent: Option<[u8; 32]>,
) -> Result<()> {
    ensure!(parent.is_none(), "scenario cannot have a parent");
    for point in index.keys() {
        ensure!(
            matches!(point, ObservationPoint::Delivery(_)),
            "scenario requires a delivery at {point}"
        );
    }
    Ok(())
}

/// Use the bounded canonical codec for metadata records.
macro_rules! metadata {
    ($ty:ty) => {
        impl $ty {
            /// Encode the canonical metadata bytes.
            pub fn encode(&self) -> Result<Vec<u8>> {
                boomerang_codec::encode_bounded(self, 64 << 20)
            }
            /// Check bounds and canonical representation before use.
            pub fn decode(bytes: &[u8]) -> Result<Self> {
                decode(bytes).context("corrupt recording metadata")
            }
        }
    };
}
/// Typed provenance stored independently of the effective configuration.
#[derive(Facet)]
pub struct OverrideEvidence {
    /// Wire identity of the application-defined change.
    pub schema: Representation,
    /// Canonical Postcard value.
    pub(crate) payload: Vec<u8>,
}
metadata!(OverrideEvidence);
metadata!(Manifest);
metadata!(DependencyEvidence);
metadata!(Completion);
metadata!(ScenarioCompletion);

/// A single occurrence with unchanged payload bytes.
#[derive(Clone, Copy)]
pub struct Event<'a> {
    /// Stable channel identity.
    pub point: &'a ObservationPoint,
    /// Full logical time.
    pub tag: Tag,
    /// Zero-based position within the tag.
    pub ordinal: u64,
    /// One canonical value.
    pub payload: &'a [u8],
}
impl Event<'_> {
    /// V1 envelope prefix in little-endian order.
    pub fn header(&self) -> [u8; 33] {
        let mut bytes = [0; 33];
        bytes[0] = 1;
        bytes[1..17].copy_from_slice(&self.tag.offset().as_nanos().to_le_bytes());
        bytes[17..25].copy_from_slice(&self.tag.microstep().to_le_bytes());
        bytes[25..].copy_from_slice(&self.ordinal.to_le_bytes());
        bytes
    }
}

/// Independent running evidence for one channel.
pub(crate) struct Progress {
    /// Ordered digest state.
    hash: blake3::Hasher,
    /// Last accepted tag.
    last: Option<Tag>,
    /// Next position if the tag repeats.
    next: u64,
    /// Total occurrences.
    count: u64,
}
impl Progress {
    /// Bind this digest to the complete channel identity.
    pub(crate) fn new(channel: &Channel) -> Result<Self> {
        let mut hash = blake3::Hasher::new_derive_key("boomerang.replay.stream.v1");
        let bytes = encode(channel)?;
        hash.update(&u64::try_from(bytes.len())?.to_le_bytes())
            .update(&bytes);
        Ok(Self {
            hash,
            last: None,
            next: 0,
            count: 0,
        })
    }
    /// Determine the next valid occurrence position.
    pub(crate) fn ordinal(&self, tag: Tag) -> u64 {
        if self.last == Some(tag) {
            self.next
        } else {
            0
        }
    }
    /// Check order before committing the envelope.
    pub(crate) fn accept(&mut self, e: Event<'_>) -> Result<()> {
        ensure!(
            self.last.is_none_or(|t| t <= e.tag),
            "corrupt occurrence order at {}",
            e.point
        );
        ensure!(
            !matches!(e.point, ObservationPoint::Delivery(_)) || e.ordinal == 0,
            "corrupt duplicate delivery at {}",
            e.point
        );
        let expected = self.ordinal(e.tag);
        if e.ordinal > expected {
            return Err(EvidenceGaps(vec![EvidenceGap {
                point: e.point.clone(),
                tag: Some(e.tag),
                expected,
                observed: e.ordinal,
            }])
            .into());
        }
        ensure!(
            e.ordinal == expected,
            "corrupt occurrence order at {}",
            e.point
        );
        let length = u64::try_from(e.payload.len())?
            .checked_add(33)
            .context("corrupt envelope size")?;
        self.hash
            .update(&length.to_le_bytes())
            .update(&e.header())
            .update(e.payload);
        self.last = Some(e.tag);
        self.next = e
            .ordinal
            .checked_add(1)
            .context("corrupt occurrence ordinal")?;
        self.count = self
            .count
            .checked_add(1)
            .context("corrupt occurrence count")?;
        Ok(())
    }
    /// Check endpoint rules and cover silence through shutdown.
    pub(crate) fn summary(&self, point: &ObservationPoint, boundary: Tag) -> Result<Summary> {
        ensure!(
            self.last.is_none_or(|t| t < boundary
                || t == boundary && matches!(point, ObservationPoint::Publication(_))),
            "corrupt horizon at {point}"
        );
        Ok(Summary {
            count: self.count,
            horizon: boundary.into(),
            digest: self.hash.finalize().as_bytes().to_vec(),
        })
    }
}

/// Prepared metadata and borrowed source histories.
pub struct Export<'a> {
    /// Original interleaving for imported histories.
    order: &'a [StreamIndex],
    /// Validated stream set and settings.
    manifest: Manifest,
    /// Sealed source.
    history: &'a Recording,
    /// Final evidence without channel summaries.
    end: FinalEvidence,
}
impl<C: Facet<'static>> RecordingBundle<C> {
    /// Resolve capabilities and settings before the adapter opens any output.
    pub fn export(&self) -> Result<Export<'_>> {
        let history = &self.history;
        let boundary = history.complete_boundary()?;
        let bindings = history
            .bindings
            .as_ref()
            .context("incompatible recording without persistence")?;
        let streams = history
            .index
            .iter()
            .map(|(p, &i)| Channel::new(p, *bindings.get(i).context("incompatible missing codec")?))
            .collect::<Result<_>>()?;
        let manifest = Manifest {
            version: 1,
            clock: "logical".into(),
            start: Tag::ZERO.into(),
            epoch: 0,
            provenance: self.provenance.clone(),
            schema: schema::<C>()?.into(),
            configuration: encode(&self.configuration)?,
            streams,
        };
        let end = if let Some(horizon) = history.scenario_horizon() {
            check_scenario(&history.index, self.parent)?;
            FinalEvidence::Scenario(ScenarioCompletion {
                horizon: horizon.into(),
                streams: vec![],
            })
        } else {
            FinalEvidence::Execution(Completion::new(history, boundary)?)
        };
        Ok(Export {
            order: &self.order,
            manifest,
            history,
            end,
        })
    }
}

impl Completion {
    /// Extract only actual execution evidence.
    pub(crate) fn new(history: &Recording, boundary: Tag) -> Result<Self> {
        let requests = history
            .requests
            .iter()
            .map(|&(tag, r)| {
                let StopRequest::Graceful { delay } = r else {
                    anyhow::bail!("incomplete aborted recording")
                };
                Ok(Request {
                    tag: tag.into(),
                    seconds: delay.as_secs(),
                    nanos: delay.subsec_nanos(),
                })
            })
            .collect::<Result<_>>()?;
        let end = Completion {
            graceful: matches!(history.execution(), Some((Terminal::Graceful, _, _))),
            boundary: boundary.into(),
            requests,
            streams: vec![],
        };
        ensure!(
            end.graceful || end.requests.is_empty(),
            "corrupt idle shutdown requests"
        );
        Ok(end)
    }
}
impl Export<'_> {
    /// Inspect metadata before creating channels.
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }
    /// Export an execution for adapters that only support termination evidence.
    pub fn write(self, emit: impl FnMut(Event<'_>) -> Result<()>) -> Result<Completion> {
        ensure!(
            matches!(self.end, FinalEvidence::Execution(_)),
            "execution export requires a recorded execution"
        );
        let FinalEvidence::Execution(end) = self.write_evidence(emit)? else {
            unreachable!("checked execution kind")
        };
        Ok(end)
    }

    /// Feed one canonical value at a time and return final evidence only after success.
    pub fn write_evidence(
        mut self,
        emit: impl FnMut(Event<'_>) -> Result<()>,
    ) -> Result<FinalEvidence> {
        self.write_events(emit)?;
        Ok(self.end)
    }

    /// Export the same events with optional implementation evidence for subsystem replay.
    pub fn write_with_dependencies(
        mut self,
        emit: impl FnMut(Event<'_>) -> Result<()>,
    ) -> Result<(FinalEvidence, Option<DependencyEvidence>)> {
        self.write_events(emit)?;
        let dependencies = match (self.history.dependencies(), &self.end) {
            (Some(summary), FinalEvidence::Execution(end)) => {
                Some(DependencyEvidence::new(summary, &self, end)?)
            }
            (Some(_), FinalEvidence::Scenario(_)) => {
                anyhow::bail!("scenario cannot have dependencies")
            }
            (None, _) => None,
        };
        Ok((self.end, dependencies))
    }

    /// Stream each payload once and finalize channel digests.
    fn write_events(&mut self, mut emit: impl FnMut(Event<'_>) -> Result<()>) -> Result<()> {
        let summaries = match &mut self.end {
            FinalEvidence::Scenario(end) => &mut end.streams,
            FinalEvidence::Execution(end) => &mut end.streams,
        };
        let history = self.history;
        let bindings = history
            .bindings
            .as_ref()
            .context("incompatible recording without persistence")?;
        let mut channels = tinymap::TinySecondaryMap::new();
        for ((point, &i), channel) in history.index.iter().zip(&self.manifest.streams) {
            let codec = bindings.get(i).context("incompatible missing codec")?.codec;
            channels.insert(i, (point, codec, Progress::new(channel)?));
        }
        let mut write = |i: StreamIndex| -> Result<()> {
            let (point, codec, progress) = channels.get_mut(i).context("missing channel")?;
            let index = usize::try_from(progress.count)?;
            let (tag, value) = history.streams[i]
                .1
                .occurrence(index)
                .context("missing occurrence")?;
            let fresh;
            let payload =
                if let Some(Some(bytes)) = history.validated.get(&i).and_then(|v| v.get(index)) {
                    bytes.as_ref()
                } else {
                    fresh = (codec.encode)(value)?;
                    &fresh
                };
            let event = Event {
                point,
                tag,
                ordinal: progress.ordinal(tag),
                payload,
            };
            progress.accept(event)?;
            emit(event)
        };
        if self.order.is_empty() {
            for &i in history.index.values() {
                for _ in 0..history.streams[i].1.count() {
                    write(i)?;
                }
            }
        } else {
            self.order.iter().copied().try_for_each(write)?;
        }
        for (point, &i) in &history.index {
            let progress = &channels.get(i).context("missing channel")?.2;
            summaries.push(progress.summary(point, history.complete_boundary()?)?);
        }
        Ok(())
    }
}

/// Logical evidence shared by typed import and encoded comparison.
struct Validation {
    /// Reference identity for optional dependency evidence.
    manifest_digest: blake3::Hash,
    /// Declared root contracts in the same order as the index.
    contracts: Vec<(String, u64)>,
    /// Manifest positions in canonical observation order.
    index: BTreeMap<ObservationPoint, StreamIndex>,
    /// Per-channel order and digest evidence.
    progress: TinyMap<StreamIndex, Progress>,
    /// An error invalidates the entire import.
    failed: bool,
}
impl Validation {
    /// Validate the logical clock and all channels, including silent ones.
    fn new(manifest: &Manifest) -> Result<Self> {
        ensure!(
            manifest.version == 1
                && manifest.clock == "logical"
                && manifest.start == Tag::ZERO.into(),
            "incompatible recording clock or version"
        );
        ensure!(
            manifest.schema.encoding == 1,
            "incompatible configuration schema"
        );
        let mut index = BTreeMap::new();
        let mut progress = TinyMap::new();
        for channel in &manifest.streams {
            let point = channel.point()?;
            ensure!(
                index.last_key_value().is_none_or(|(last, _)| last < &point),
                "corrupt duplicate or unordered channel"
            );
            ensure!(
                channel.schema.encoding == 1 && channel.path == point.port().to_canonical_string(),
                "incompatible channel identity at {point}"
            );
            index.insert(point, progress.insert(Progress::new(channel)?));
        }
        Ok(Self {
            manifest_digest: blake3::hash(&manifest.encode()?),
            contracts: manifest
                .streams
                .iter()
                .map(|channel| (channel.contract.clone(), channel.version))
                .collect(),
            index,
            progress,
            failed: false,
        })
    }
    /// Check the envelope and return its manifest position.
    fn accept(&mut self, event: Event<'_>) -> Result<StreamIndex> {
        ensure!(!self.failed, "incomplete failed import");
        self.failed = true;
        let i = *self
            .index
            .get(event.point)
            .context("corrupt undeclared channel")?;
        boomerang_codec::check_payload_size(event.payload)?;
        self.progress[i].accept(event)?;
        self.failed = false;
        Ok(i)
    }
    /// Verify all stream summaries against the same logical boundary.
    fn check_summaries(&self, summaries: &[Summary], boundary: Tag) -> Result<()> {
        ensure!(
            !self.failed && summaries.len() == self.index.len(),
            "incomplete recording summaries"
        );
        let mut gaps = Vec::new();
        for ((point, &i), summary) in self.index.iter().zip(summaries) {
            let actual = self.progress[i].summary(point, boundary)?;
            ensure!(
                summary.horizon == actual.horizon,
                "corrupt horizon at {point}"
            );
            if summary.count > actual.count {
                gaps.push(EvidenceGap {
                    point: point.clone(),
                    tag: None,
                    expected: summary.count,
                    observed: actual.count,
                });
            } else {
                ensure!(
                    summary.count == actual.count,
                    "unexpected extra occurrences at {point}"
                );
                ensure!(summary.digest == actual.digest, "corrupt digest at {point}");
            }
        }
        ensure!(gaps.is_empty(), EvidenceGaps(gaps));
        Ok(())
    }

    /// Seal typed histories or return just the validated evidence for comparison.
    fn finish_evidence(
        self,
        end: FinalEvidence,
        parent: Option<[u8; 32]>,
        mut history: Recording,
        dependencies: Option<DependencyEvidence>,
    ) -> Result<(Recording, Vec<Summary>)> {
        if let Some(evidence) = dependencies {
            history.dependencies = Some(Box::new(evidence.verify(&self, &end)?));
        }
        match end {
            FinalEvidence::Execution(end) => Ok((self.finish(&end, history)?, end.streams)),
            FinalEvidence::Scenario(end) => {
                check_scenario(&self.index, parent)?;
                let horizon = Tag::try_from(end.horizon)?;
                self.check_summaries(&end.streams, horizon)?;
                if history.bindings.is_some() {
                    history.index = self.index;
                }
                history.end = Some(End::Scenario(horizon));
                Ok((history, end.streams))
            }
        }
    }

    /// Check summaries and seal termination with any typed histories.
    fn finish(self, end: &Completion, mut history: Recording) -> Result<Recording> {
        let boundary = Tag::try_from(end.boundary)?;
        self.check_summaries(&end.streams, boundary)?;
        ensure!(
            end.graceful || end.requests.is_empty(),
            "corrupt idle shutdown requests"
        );
        let latest = self
            .progress
            .values()
            .filter_map(|p| p.last)
            .max()
            .unwrap_or(Tag::ZERO);
        if history.bindings.is_some() {
            history.index = self.index;
        }
        let mut recorder = Recorder::imported(history, latest);
        for request in &end.requests {
            ensure!(request.nanos < 1_000_000_000, "corrupt stop delay");
            let delay = Duration::new(request.seconds, request.nanos);
            recorder.accepted_stop(request.tag.try_into()?, StopRequest::Graceful { delay });
        }
        recorder.end(
            if end.graceful {
                Terminal::Graceful
            } else {
                Terminal::Idle
            },
            Some(boundary),
        );
        let history = recorder
            .seal()
            .context("corrupt stop order or completion boundary")?;
        history.complete_boundary()?;
        Ok(history)
    }
}

/// Private typed reconstruction until all completion evidence agrees.
pub struct Import<C> {
    /// Inaccessible until final validation.
    bundle: RecordingBundle<C>,
    /// Logical evidence for the same selection.
    validation: Validation,
}
impl<C: Facet<'static>> Import<C> {
    /// Check every manifest channel against declarations before decoding values.
    pub fn new(app: &impl Declarations, manifest: &Manifest) -> Result<Self> {
        let validation = Validation::new(manifest)?;
        ensure!(
            manifest.schema == schema::<C>()?.into(),
            "incompatible configuration schema"
        );
        let view = app.declarations();
        let Streams(owner, _) = view.0;
        let mut history = Recording {
            owner: owner.clone(),
            ..Default::default()
        };
        let mut bindings = tinymap::TinySecondaryMap::new();
        for ((point, &i), channel) in validation.index.iter().zip(&manifest.streams) {
            let binding = view
                .binding(point)
                .with_context(|| format!("incompatible channel {point}"))?;
            ensure!(
                *channel == Channel::new(point, binding)?,
                "incompatible channel identity at {point}"
            );
            let position = history
                .streams
                .insert((owner.clone(), (binding.codec.empty)()));
            debug_assert_eq!(position, i);
            bindings.insert(i, binding);
        }
        history.bindings = Some(bindings);
        let bundle = RecordingBundle {
            order: Vec::new(),
            storage_stop: None,
            profiles: Vec::new(),
            parent: None,
            change: None,
            history,
            provenance: manifest.provenance.clone(),
            configuration: decode(&manifest.configuration).context("corrupt configuration")?,
        };
        Ok(Self { bundle, validation })
    }
    /// Accept an occurrence in file order. Any failure invalidates the builder.
    pub fn push(&mut self, event: Event<'_>) -> Result<()> {
        let i = self.validation.accept(event)?;
        self.validation.failed = true;
        let history = &mut self.bundle.history;
        let binding = history
            .bindings
            .as_ref()
            .and_then(|b| b.get(i))
            .context("incompatible missing codec")?;
        let value = (binding.codec.decode)(event.payload)
            .with_context(|| format!("corrupt payload at {}", event.point))?;
        history.streams[i].1.push(event.tag, value.as_ref())?;
        self.bundle.order.push(i);
        self.validation.failed = false;
        Ok(())
    }
    /// Release typed histories only after validating termination and all summaries.
    pub fn finish(mut self, end: &Completion) -> Result<RecordingBundle<C>> {
        self.bundle.history = self.validation.finish(end, self.bundle.history)?;
        Ok(self.bundle)
    }

    /// Retain validated storage metadata when exporting this history again.
    pub fn with_storage_evidence(
        mut self,
        stop: Option<crate::streaming::StoragePressure>,
        profiles: crate::streaming::Profiles,
    ) -> Self {
        self.bundle.storage_stop = stop;
        self.bundle.profiles = profiles;
        self
    }

    /// Restore an optional change from the storage adapter.
    pub fn with_override_evidence(mut self, change: Option<OverrideEvidence>) -> Self {
        self.bundle.change = change;
        self
    }

    /// Validate final evidence and preserve optional execution lineage.
    pub fn finish_evidence(
        self,
        end: FinalEvidence,
        parent: Option<[u8; 32]>,
    ) -> Result<RecordingBundle<C>> {
        self.finish_with_dependencies(end, parent, None)
    }

    /// Verify any supplied reference graph before releasing the recording.
    pub fn finish_with_dependencies(
        mut self,
        end: FinalEvidence,
        parent: Option<[u8; 32]>,
        dependencies: Option<DependencyEvidence>,
    ) -> Result<RecordingBundle<C>> {
        ensure!(
            self.bundle.change.is_none() || matches!(end, FinalEvidence::Execution(_)),
            "scenario cannot have an override"
        );
        let (history, _) =
            self.validation
                .finish_evidence(end, parent, self.bundle.history, dependencies)?;
        self.bundle.history = history;
        self.bundle.parent = parent;
        Ok(self.bundle)
    }
}

mod encoded;
pub use encoded::{ComparisonOutcome, ComparisonSummary, Difference, Encoded, Scan};

mod inspection;
pub use inspection::{Inspect, Inspection, InspectionEnd, OccurrenceInfo, StreamInfo};
