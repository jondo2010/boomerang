//! Bind stream selections to a single image and collect accepted events.
use super::*;
use boomerang_runtime_types::image::PortIndex;
use tinymap::TinySecondaryMap;

/// Single-use selection of typed streams.
#[derive(Default)]
pub struct Capture {
    /// Streaming settings, if supplied by the application.
    #[cfg(feature = "persistence")]
    pub(crate) options: Option<Box<streaming::Options>>,
    /// Explicit streams with typed histories.
    recording: Recording,
    /// Candidates derived from a deployment boundary.
    #[cfg(feature = "persistence")]
    automatic: Option<Automatic>,
}

/// Keep structural candidates separate from explicit observations until compilation.
#[cfg(feature = "persistence")]
struct Automatic {
    /// Declaring application, including for an empty cut.
    owner: Arc<()>,
    /// Whole roots selected for isolated replay.
    roots: std::collections::BTreeSet<boomerang_identity::ComponentInstanceId>,
    /// Structural candidates before reference deployment analysis.
    points: Vec<ObservationPoint>,
}

impl Capture {
    /// Activate a declared stream. Duplicate or foreign selections fail preflight.
    pub fn capture<T: Clone + Send + Sync + 'static>(mut self, stream: &Stream<T>) -> Self {
        self.select(stream, Box::new(Arc::new(Vec::<RecordedEvent<T>>::new())));
        self
    }

    /// Allocate one dense index in selection order.
    fn select<T>(&mut self, stream: &Stream<T>, history: Box<dyn History>) -> StreamIndex {
        let index = self
            .recording
            .streams
            .insert((stream.owner.clone(), history));
        self.recording.index.insert(stream.point.clone(), index);
        index
    }

    /// Refine automatic publications before codec lookup. Explicit histories remain independent.
    pub fn with_dependencies(mut self, summary: DependencySummary) -> Result<Self> {
        #[cfg(feature = "persistence")]
        if let Some(automatic) = &mut self.automatic {
            let paths = summary.feedback(&automatic.roots)?;
            automatic.points.retain(|point| match point {
                ObservationPoint::Delivery(_) => true,
                ObservationPoint::Publication(port) => {
                    let required = paths.iter().any(|path| &path.source == port);
                    #[cfg(feature = "hosted-tracing")]
                    if !required {
                        tracing::debug!(target: "boomerang::replay", publication = %port,
                            "Skip automatic capture. The reference deployment has no return path");
                    }
                    required
                }
            });
        }
        self.recording.dependencies = Some(Box::new(summary));
        Ok(self)
    }

    /// Resolve logical selectors against the expanded application before lowering.
    pub fn resolve(
        self,
        owner: &Streams,
        limit: Option<Tag>,
        mut validate: impl FnMut(&ObservationPoint, TypeId) -> Result<()>,
    ) -> Result<Resolved> {
        #[cfg(feature = "persistence")]
        ensure!(
            self.options.is_none() || self.automatic.is_none(),
            "automatic feedback capture cannot stream"
        );
        let mut recording = self.recording;
        recording.owner = owner.0.clone();
        ensure!(
            recording.index.len() == recording.streams.len(),
            "duplicate recording stream"
        );
        for (point, &index) in &recording.index {
            let (origin, stream) = &recording.streams[index];
            ensure!(Arc::ptr_eq(&owner.0, origin), "foreign recording stream");
            #[cfg(feature = "hosted-tracing")]
            tracing::debug!(target: "boomerang::replay", stream = %point, "Capture explicit observation");
            #[cfg(feature = "persistence")]
            let ty = recording
                .bindings
                .as_ref()
                .and_then(|b| b.get(index))
                .map_or_else(|| stream.payload(), |b| b.codec.ty);
            #[cfg(not(feature = "persistence"))]
            let ty = stream.payload();
            validate(point, ty)?;
            #[cfg(feature = "persistence")]
            if let Some(bindings) = &recording.bindings {
                let declared = owner.capture_binding(point)?;
                ensure!(
                    bindings
                        .get(index)
                        .is_some_and(|b| b.codec.ty == declared.codec.ty),
                    "missing persistent binding at {point}"
                );
            }
        }
        #[cfg(feature = "persistence")]
        if let Some(automatic) = self.automatic {
            ensure!(
                Arc::ptr_eq(&automatic.owner, &owner.0),
                "foreign recording boundary"
            );
            for point in automatic.points {
                if recording.index.contains_key(&point) {
                    continue;
                }
                #[cfg(feature = "hosted-tracing")]
                tracing::debug!(target: "boomerang::replay", stream = %point, "Capture boundary evidence required by the reference deployment");
                let binding = owner.capture_binding(&point)?;
                validate(&point, binding.codec.ty)?;
                let index = recording
                    .streams
                    .insert((owner.0.clone(), (binding.codec.empty)()));
                recording.index.insert(point, index);
                recording
                    .bindings
                    .as_mut()
                    .context("missing persistent capture")?
                    .insert(index, binding);
            }
        }
        Ok(Resolved {
            #[cfg(feature = "persistence")]
            prepared: self
                .options
                .map(|o| o.prepare(&recording).map(Box::new))
                .transpose()?,
            recording,
            limit,
        })
    }
}

/// A validated selection for one compilation. Several points can share one image slot.
pub struct Resolved {
    /// Validated storage settings before execution.
    #[cfg(feature = "persistence")]
    prepared: Option<Box<streaming::Prepared>>,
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
            #[cfg(feature = "persistence")]
            prepared: self.prepared,
            #[cfg(feature = "persistence")]
            active: None,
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
    /// Producer for the current execution.
    #[cfg(feature = "persistence")]
    pub(crate) active: Option<Box<streaming::Active>>,
    /// Validated storage settings before execution.
    #[cfg(feature = "persistence")]
    pub(crate) prepared: Option<Box<streaming::Prepared>>,
    /// Histories and stop evidence for this run.
    pub(crate) recording: Recording,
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
            prepared: None,
            active: None,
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
                #[cfg(feature = "persistence")]
                if let Some(active) = &mut self.active {
                    active.capture(i, tag, value, &self.recording)?;
                    continue;
                }
                #[cfg(feature = "persistence")]
                ensure!(self.prepared.is_none(), "streaming not started");
                self.recording.streams[i]
                    .1
                    .push(tag, value)
                    .inspect_err(|_| self.invalid = true)?;
            }
        }
        Ok(())
    }

    /// Preserve canonical payloads for persistent channels that share the accepted slot.
    #[cfg(feature = "persistence")]
    pub(super) fn retain_payload(&mut self, port: PortIndex, bytes: Arc<[u8]>) {
        if self.recording.bindings.is_some() {
            if let Some(indices) = self.ports.get(port) {
                for &i in indices {
                    let count = self.recording.streams[i].1.count();
                    let cache = self.recording.validated.entry(i).or_default();
                    cache.resize(count - 1, None);
                    cache.push(Some(bytes.clone()));
                }
            }
        }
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
        #[cfg(feature = "persistence")]
        if let Some(active) = &self.active {
            if self.recording.requests.len() >= 4096 {
                active.stop_overflow(tag);
                return;
            }
        }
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
        #[cfg(feature = "persistence")]
        ensure!(!self.is_streaming(), "streaming retained no history");
        ensure!(!self.invalid, "capture is closed or incomplete");
        self.recording
            .end
            .context("recording has no completion evidence through its final event")?;
        Ok(self.recording)
    }
}

/// Select only streams with canonical payload support.
#[cfg(feature = "persistence")]
pub struct PersistentCapture(pub(crate) Capture);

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
        PersistentCapture(Capture {
            recording: Self {
                bindings: Some(Default::default()),
                ..Self::default()
            },
            automatic: None,
            options: None,
        })
    }
}

#[cfg(feature = "persistence")]
impl PersistentCapture {
    /// Defer automatic capture until the deployment resolves its actual implementations.
    pub fn automatic(
        mut self,
        owner: &Streams,
        roots: &std::collections::BTreeSet<boomerang_identity::ComponentInstanceId>,
        points: impl IntoIterator<Item = ObservationPoint>,
    ) -> Result<Self> {
        ensure!(self.0.automatic.is_none(), "duplicate recording boundary");
        self.0.automatic = Some(Automatic {
            roots: roots.clone(),
            owner: owner.0.clone(),
            points: points.into_iter().collect(),
        });
        Ok(self)
    }

    /// Merge declared observations across named selections before image binding.
    pub fn union(
        mut self,
        owner: &Streams,
        points: impl IntoIterator<Item = ObservationPoint>,
    ) -> Result<Self> {
        let recording = &mut self.0.recording;
        for point in points {
            if recording.index.contains_key(&point) {
                continue;
            }
            let binding = owner.capture_binding(&point)?;
            let index = recording
                .streams
                .insert((owner.0.clone(), (binding.codec.empty)()));
            recording.index.insert(point, index);
            recording
                .bindings
                .as_mut()
                .context("missing persistent capture")?
                .insert(index, binding);
        }
        Ok(self)
    }

    /// Select a declared stream with a persistent payload.
    pub fn capture<T: PersistentPayload + Clone + Send + Sync + 'static>(
        self,
        stream: &Stream<T>,
    ) -> Self {
        let mut capture = self.0;
        if let Some(binding) = stream.binding {
            let index = capture.select(stream, (binding.codec.empty)());
            if let Some(bindings) = &mut capture.recording.bindings {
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
