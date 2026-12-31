//! Bind stream selections to a single image and collect accepted events.
use super::*;
use boomerang_runtime_types::image::PortIndex;
use tinymap::TinySecondaryMap;

/// Single-use selection of typed streams.
#[derive(Default)]
pub struct Capture(Recording);

impl Capture {
    /// Activate a declared stream. Duplicate or foreign selections fail preflight.
    pub fn capture<T: Clone + Send + Sync + 'static>(mut self, stream: &Stream<T>) -> Self {
        self.select(stream, Box::new(Arc::new(Vec::<RecordedEvent<T>>::new())));
        self
    }

    /// Allocate one dense index in selection order.
    fn select<T>(&mut self, stream: &Stream<T>, history: Box<dyn History>) -> StreamIndex {
        let index = self.0.streams.insert((stream.owner.clone(), history));
        self.0.index.insert(stream.point.clone(), index);
        index
    }

    /// Resolve logical selectors against the expanded application before lowering.
    pub fn resolve(
        self,
        owner: &Streams,
        limit: Option<Tag>,
        mut validate: impl FnMut(&ObservationPoint, TypeId) -> Result<()>,
    ) -> Result<Resolved> {
        let mut recording = self.0;
        recording.owner = owner.0.clone();
        ensure!(
            recording.index.len() == recording.streams.len(),
            "duplicate recording stream"
        );
        for (point, &index) in &recording.index {
            let (origin, stream) = &recording.streams[index];
            ensure!(Arc::ptr_eq(&owner.0, origin), "foreign recording stream");
            validate(point, stream.payload())?;
            #[cfg(feature = "persistence")]
            if let Some(bindings) = &recording.bindings {
                let declared = owner.binding(point)?;
                ensure!(
                    bindings
                        .get(index)
                        .is_some_and(|b| b.codec.ty == declared.codec.ty),
                    "missing persistent binding at {point}"
                );
            }
        }
        Ok(Resolved { recording, limit })
    }
}

/// A validated selection for one compilation. Several points can share one image slot.
pub struct Resolved {
    /// Empty histories for the selected points.
    pub(super) recording: Recording,
    /// Optional exclusive verification boundary.
    limit: Option<Tag>,
}

impl Resolved {
    /// Attach the compiler's storage assignments to the selected logical endpoints.
    pub fn bind(self, ports: &BTreeMap<PortId, PortIndex>) -> Result<Recorder> {
        let mut bindings = TinySecondaryMap::<_, Vec<_>>::new();
        for (point, &i) in &self.recording.index {
            let &port = ports
                .get(point.port())
                .with_context(|| format!("missing recording endpoint {point}"))?;
            if let Some(indices) = bindings.get_mut(port) {
                indices.push(i);
            } else {
                bindings.insert(port, vec![i]);
            }
        }
        Ok(Recorder {
            recording: self.recording,
            ports: bindings,
            latest: Tag::ZERO,
            limit: self.limit,
            guarded: false,
            invalid: false,
        })
    }
}

/// Mutable evidence owned by one scheduler binding. Only sealed evidence supports playback.
pub struct Recorder {
    /// Histories and stop evidence for this run.
    recording: Recording,
    /// History indices for each selected storage slot.
    ports: TinySecondaryMap<PortIndex, Vec<StreamIndex>>,
    /// Earliest valid completion tag across events and stop requests.
    latest: Tag,
    /// Optional exclusive verification boundary.
    limit: Option<Tag>,
    /// The scheduler stopped at the verification boundary.
    guarded: bool,
    /// A lost event or invalid transition prevents sealing.
    invalid: bool,
}

impl Recorder {
    /// Resume completion checks after importing typed occurrences without image slots.
    #[cfg(feature = "persistence")]
    pub(super) fn imported(recording: Recording, latest: Tag) -> Self {
        Self {
            recording,
            latest,
            ports: TinySecondaryMap::new(),
            limit: None,
            guarded: false,
            invalid: false,
        }
    }

    /// Exclusive verification boundary independent of an application stop.
    pub fn guard(&self) -> Option<Tag> {
        self.limit
    }

    /// Snapshot a selected value before the next occurrence replaces it.
    pub fn capture_port(&mut self, port: PortIndex, tag: Tag, value: &dyn Any) -> Result<()> {
        self.invalid |= self.recording.end.is_some();
        ensure!(!self.invalid, "capture is closed or incomplete");
        if let Some(indices) = self.ports.get(port) {
            self.latest = self.latest.max(tag);
            for &i in indices {
                self.recording.streams[i]
                    .1
                    .push(tag, value)
                    .inspect_err(|_| self.invalid = true)?;
            }
        }
        Ok(())
    }

    /// Record application intent separately from the assigned stop tag.
    pub fn accepted_stop(&mut self, tag: Tag, request: StopRequest) {
        self.invalid |= self.recording.end.is_some()
            || self
                .recording
                .requests
                .last()
                .is_some_and(|(previous, _)| *previous > tag);
        self.latest = self.latest.max(tag);
        self.recording.requests.push((tag, request));
    }

    /// A forced cutoff cannot count as application termination.
    pub fn reached_limit(&mut self) {
        self.invalid |= self.recording.end.is_some();
        self.guarded = true;
    }

    /// Retain completion only when it covers all captured occurrences.
    pub fn end(&mut self, terminal: Terminal, boundary: Option<Tag>) {
        self.invalid |= self.recording.end.is_some()
            || boundary
                .is_none_or(|tag| tag < self.latest || self.limit.is_some_and(|limit| tag > limit));
        self.recording.end = boundary.map(|tag| End::Execution(terminal, tag, self.guarded));
    }

    /// Discard image bindings and return the logical evidence after shutdown.
    pub fn seal(self) -> Result<Recording> {
        ensure!(!self.invalid, "capture is closed or incomplete");
        self.recording
            .end
            .context("recording has no completion evidence through its final event")?;
        Ok(self.recording)
    }
}

/// Select only streams with canonical payload support.
#[cfg(feature = "persistence")]
pub struct PersistentCapture(Capture);

#[cfg(feature = "persistence")]
impl Recording {
    /// Start a persistent recording selection.
    ///
    /// ```compile_fail,E0277
    /// use boomerang_replay::{Recording, Stream};
    /// #[derive(Clone)]
    /// struct Local;
    /// fn select(local: &Stream<Local>) {
    ///     Recording::persistent().capture(local);
    /// }
    /// ```
    pub fn persistent() -> PersistentCapture {
        PersistentCapture(Capture(Self {
            bindings: Some(Default::default()),
            ..Self::default()
        }))
    }
}

#[cfg(feature = "persistence")]
impl PersistentCapture {
    /// Select a declared stream with a persistent payload.
    pub fn capture<T: PersistentPayload + Clone + Send + Sync + 'static>(
        self,
        stream: &Stream<T>,
    ) -> Self {
        let mut capture = self.0;
        if let Some(binding) = stream.binding {
            let index = capture.select(stream, (binding.codec.empty)());
            if let Some(bindings) = &mut capture.0.bindings {
                bindings.insert(index, binding);
            }
        } else {
            capture = capture.capture(stream);
        }
        Self(capture)
    }

    /// Supply the selection to a deployment.
    pub fn finish(self) -> Capture {
        self.0
    }
}
