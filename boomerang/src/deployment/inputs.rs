//! Declare recorded inputs once, before selecting a deployment.
use super::{Application, Boundary, Deployment};
use crate::{
    builder::compiler::{ComponentInstanceId, Instance, ObservationPoint},
    replay::{Mcap, StreamingRecording},
    runtime::Tag,
    Capture, CompiledApplication, PersistentCapture, PersistentPayload, Recording, Stream,
};
use anyhow::{ensure, Context, Result};
use facet::Facet;
use std::{
    any::Any,
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

/// Select how a deployment obtains its declared inputs.
#[derive(Default)]
pub enum InputMode {
    /// Use the configured producers.
    #[default]
    Direct,
    /// Persist deliveries from configured producers.
    Record(PathBuf),
    /// Configure container limits and compression.
    Destination(boomerang_mcap::McapDestination),
    /// Replace the producers with indexed deliveries.
    Replay(PathBuf),
}

/// Apply typed validation to one decoded occurrence or finalize a silent or complete stream.
type Check<'a> = Box<dyn FnMut(Option<(Tag, &dyn Any)>, bool) -> Result<()> + 'a>;
/// Derive effective settings from validated original settings.
type Resolve<'a, C> = Box<dyn FnOnce(&C, &mut C) -> Result<()> + 'a>;

/// A set of incoming logical deliveries and the roots they replace.
pub struct InputProfile<'a, C> {
    /// Application that issued all handles.
    app: &'a Application,
    /// Capture selection shares its handles with playback.
    capture: PersistentCapture,
    /// Canonical destination path to producer and typed validator.
    streams: BTreeMap<String, (ComponentInstanceId, Check<'a>)>,
    /// Optional settings validation and overrides.
    resolve: Option<Resolve<'a, C>>,
}

impl Application {
    /// Start a recording boundary for one run.
    pub fn inputs<C>(&self) -> InputProfile<'_, C> {
        InputProfile {
            app: self,
            capture: Recording::persistent(),
            streams: BTreeMap::new(),
            resolve: None,
        }
    }
}

impl<'a, C> InputProfile<'a, C> {
    /// Record a delivery and replace its source during playback.
    pub fn delivery<T: PersistentPayload + Clone + Send + Sync + 'static>(
        &mut self,
        source: &Instance<impl Sized>,
        stream: &Stream<T>,
    ) -> Result<()> {
        self.checked_delivery(source, stream, (), |_, _, _| Ok(()), |_| Ok(()))
    }

    /// Check borrowed values during indexed preflight. Finish also runs on a silent stream.
    pub fn checked_delivery<T: PersistentPayload + Clone + Send + Sync + 'static, S: 'a>(
        &mut self,
        source: &Instance<impl Sized>,
        stream: &Stream<T>,
        state: S,
        check: impl FnMut(&mut S, Tag, &T) -> Result<()> + 'a,
        finish: impl Fn(&S) -> Result<()> + 'a,
    ) -> Result<()> {
        self.checked_delivery_with_stop(source, stream, state, check, move |state, _| finish(state))
    }

    /// Pass a validated external storage stop to the final check, including on silent channels.
    pub fn checked_delivery_with_stop<
        T: PersistentPayload + Clone + Send + Sync + 'static,
        S: 'a,
    >(
        &mut self,
        source: &Instance<impl Sized>,
        stream: &Stream<T>,
        mut state: S,
        mut check: impl FnMut(&mut S, Tag, &T) -> Result<()> + 'a,
        finish: impl Fn(&S, bool) -> Result<()> + 'a,
    ) -> Result<()> {
        ensure!(
            self.app.roots.identity().owns(source) && self.app.streams.owns(stream),
            "foreign input handle"
        );
        let ObservationPoint::Delivery(port) = stream.point() else {
            anyhow::bail!("expected a delivery stream")
        };
        let path = port.to_canonical_string();
        ensure!(!self.streams.contains_key(&path), "duplicate input {path}");
        let validate: Check<'a> = Box::new(move |event, external| match event {
            Some((tag, value)) => check(
                &mut state,
                tag,
                value.downcast_ref().context("unexpected input type")?,
            ),
            None => finish(&state, external),
        });
        self.streams.insert(path, (source.id().clone(), validate));
        self.capture =
            std::mem::replace(&mut self.capture, Recording::persistent()).capture(stream);
        Ok(())
    }

    /// Record the revision that produced the inputs.
    pub fn with_source_revision(mut self, revision: Option<&str>) -> Self {
        self.capture = self.capture.with_source_revision(revision);
        self
    }

    /// Check recorded settings and apply explicit overrides before device initialization.
    pub fn resolve_config(mut self, apply: impl FnOnce(&C, &mut C) -> Result<()> + 'a) -> Self {
        self.resolve = Some(Box::new(apply));
        self
    }

    /// Verify that removing the specified producers leaves exactly the declared inputs.
    fn retained(&self) -> Result<BTreeSet<ComponentInstanceId>> {
        ensure!(!self.streams.is_empty(), "no inputs declared");
        let removed: BTreeSet<_> = self.streams.values().map(|(id, _)| id).collect();
        let cut = self
            .app
            .boundary(
                self.app
                    .roots
                    .contracts()
                    .map(|(id, _)| id)
                    .filter(|id| !removed.contains(id)),
            )?
            .cut;
        let mut count = 0;
        for edge in cut.edges {
            if removed.contains(&edge.from) && !removed.contains(&edge.to) {
                let path = edge.link.destination().to_canonical_string();
                ensure!(
                    self.streams
                        .get(&path)
                        .is_some_and(|(id, _)| id == &edge.from),
                    "uncovered input {path} from {}",
                    edge.from
                );
                count += 1;
            }
        }
        ensure!(
            count == self.streams.len(),
            "input profile does not match the selected boundary"
        );
        Ok(cut.roots)
    }
}

/// One ordinary input profile and isolated logical selections from the same recording.
pub struct InputProfiles<'a, C> {
    /// Additional cross-channel semantic checks, resolved once per manifest entry.
    checks: BTreeMap<String, Check<'a>>,
    /// Minimum free space for a new recording.
    floor: u64,
    /// Name of the physical playback selection.
    default: &'static str,
    /// Original input declarations and validators.
    inputs: InputProfile<'a, C>,
    /// Whole-root cuts with additional checked publications.
    isolated: BTreeMap<&'static str, Boundary<'a>>,
}
impl<'a, C> InputProfiles<'a, C> {
    /// Name the default input selection.
    pub fn new(default: &'static str, inputs: InputProfile<'a, C>) -> Self {
        Self {
            checks: Default::default(),
            floor: 0,
            default,
            inputs,
            isolated: BTreeMap::new(),
        }
    }
    /// Check a delivery or projected publication in recording order before device initialization.
    pub fn check<T, E: 'static>(
        &mut self,
        stream: &Stream<T>,
        mut visit: impl FnMut(Tag, &E) -> Result<()> + 'a,
    ) -> Result<()> {
        ensure!(
            self.inputs.app.streams.owns(stream),
            "foreign evidence stream"
        );
        let path = stream.point().port().to_canonical_string();
        ensure!(
            !self.checks.contains_key(&path),
            "duplicate validator for {path}"
        );
        self.checks.insert(
            path,
            Box::new(move |event, _| {
                if let Some((tag, value)) = event {
                    visit(tag, value.downcast_ref().context("wrong evidence type")?)?;
                }
                Ok(())
            }),
        );
        Ok(())
    }
    /// Request an orderly stop near the available space threshold.
    pub fn free_space_floor(mut self, bytes: u64) -> Self {
        self.floor = bytes;
        self
    }
    /// Add the incoming deliveries and feedback publications of a logical cut.
    pub fn isolated(&mut self, name: &'static str, boundary: Boundary<'a>) -> Result<()> {
        ensure!(
            std::ptr::eq(boundary.streams, &self.inputs.app.streams),
            "foreign replay boundary"
        );
        ensure!(
            !name.is_empty() && name != self.default && !self.isolated.contains_key(name),
            "duplicate or empty profile {name}"
        );
        ensure!(
            !boundary.cut.observations.is_empty(),
            "empty replay boundary"
        );
        self.isolated.insert(name, boundary);
        Ok(())
    }
    /// Compare an additional publication from the retained roots.
    pub fn publication<T>(&mut self, name: &str, stream: &Stream<T>) -> Result<()> {
        ensure!(self.inputs.app.streams.owns(stream), "foreign publication");
        let boundary = self
            .isolated
            .get_mut(name)
            .context("unknown isolated profile")?;
        let ObservationPoint::Publication(port) = stream.point() else {
            anyhow::bail!("expected publication")
        };
        ensure!(
            boundary
                .cut
                .roots
                .iter()
                .any(|id| port.path().segments().starts_with(id.path().segments())),
            "publication outside retained roots"
        );
        boundary.cut.observations.insert(stream.point().clone());
        Ok(())
    }
}

/// The selected source stays alive through provider installation.
enum Source<'a, C> {
    /// Closed logical subsystem and its reference.
    Isolated(Box<StreamingRecording<C>>, Boundary<'a>),
    /// Original producers.
    Direct,
    /// Streaming output selection.
    Record(Box<Capture>),
    /// Verified file and retained component roots.
    Replay(
        Box<StreamingRecording<C>>,
        BTreeSet<ComponentInstanceId>,
        BTreeSet<String>,
    ),
}

/// Effective settings and preflight evidence for a single deployment.
pub struct PreparedInputs<'a, C> {
    /// Selected replay profile.
    name: &'static str,
    /// Declaration identity for deployment validation.
    app: &'a Application,
    /// Configuration after applying recorded settings and overrides.
    config: C,
    /// Source selected before opening devices.
    source: Source<'a, C>,
}

impl<'a, C: Facet<'static> + Clone> InputProfile<'a, C> {
    /// Validate the complete indexed session before constructing device configurations.
    pub fn prepare(self, mode: InputMode, config: C) -> Result<PreparedInputs<'a, C>> {
        InputProfiles::new("default", self).prepare(mode, None, config)
    }
}

impl<'a, C: Facet<'static> + Clone> InputProfiles<'a, C> {
    /// Validate the entire recording before selecting providers.
    pub fn prepare(
        self,
        mode: InputMode,
        profile: Option<&str>,
        mut config: C,
    ) -> Result<PreparedInputs<'a, C>> {
        ensure!(
            profile.is_none() || matches!(mode, InputMode::Replay(_)),
            "profile requires replay"
        );
        let Self {
            checks: mut validators,
            floor,
            default,
            mut inputs,
            mut isolated,
        } = self;
        ensure!(!default.is_empty(), "empty default profile");
        let selected = profile.unwrap_or(default);
        ensure!(
            selected == default || isolated.contains_key(selected),
            "unknown replay profile {selected}"
        );
        let original: BTreeSet<_> = inputs.streams.keys().cloned().collect();
        let mut membership = vec![(
            default.to_string(),
            original.iter().cloned().collect::<Vec<_>>(),
        )];
        let mut additional = BTreeSet::new();
        for (name, boundary) in &isolated {
            additional.extend(boundary.cut.observations.iter().cloned());
            let mut paths: Vec<_> = boundary
                .cut
                .observations
                .iter()
                .map(|p| p.port().to_canonical_string())
                .collect();
            paths.sort();
            membership.push((name.to_string(), paths));
        }
        let mode = match mode {
            InputMode::Record(path) => InputMode::Destination(Mcap::create(path)?),
            other => other,
        };
        let choice = isolated.remove_entry(selected);
        let name = choice.as_ref().map_or(default, |(name, _)| *name);
        let extra: BTreeSet<_> = additional
            .iter()
            .map(|p| p.port().to_canonical_string())
            .collect();
        let source = match mode {
            InputMode::Direct => Source::Direct,
            InputMode::Record(_) => unreachable!(),
            InputMode::Destination(destination) => {
                inputs.retained()?;
                let destination = if floor == 0 {
                    destination
                } else {
                    destination.free_space_floor(floor)
                };
                if membership.len() > 1 {
                    inputs.capture = inputs
                        .capture
                        .union(&inputs.app.streams, additional)?
                        .profiles(membership);
                }
                Source::Record(Box::new(
                    inputs.capture.configuration(&config).write_to(destination),
                ))
            }
            InputMode::Replay(path) => {
                let retained = inputs.retained()?;
                let (recording, checks) = Mcap::open(path)?.stream_bound::<C, _>(
                    inputs.app,
                    |path| {
                        let check = inputs.streams.remove(path).map(|(_, check)| check);
                        ensure!(
                            check.is_some() || extra.contains(path),
                            "unexpected input {path}"
                        );
                        Ok((check, validators.remove(path)))
                    },
                    |(input, additional), path, tag, value| {
                        for check in input.iter_mut().chain(additional) {
                            check(Some((tag, value)), false)
                                .with_context(|| format!("invalid input {path} at {tag:?}"))?;
                        }
                        Ok(())
                    },
                )?;
                ensure!(
                    recording.is_graceful(),
                    "input recording requires graceful shutdown"
                );
                for ((path, _), (mut check, _)) in recording.streams().zip(checks) {
                    if let Some(check) = &mut check {
                        check(None, recording.storage_stop().is_some())
                            .with_context(|| format!("incomplete input {path}"))?;
                    }
                }
                ensure!(
                    inputs.streams.is_empty(),
                    "missing recorded inputs: {:?}",
                    inputs.streams.keys()
                );
                if recording.profiles().is_empty() {
                    ensure!(
                        choice.is_none()
                            && recording.streams().all(|(path, _)| original.contains(path)),
                        "missing isolated profile evidence"
                    );
                } else {
                    ensure!(
                        recording.profiles() == &membership,
                        "incompatible replay profiles"
                    );
                }
                config = recording.configuration().clone();
                if let Some(resolve) = inputs.resolve {
                    resolve(recording.configuration(), &mut config)?;
                }
                match choice {
                    Some((_, boundary)) => Source::Isolated(Box::new(recording), boundary),
                    None => Source::Replay(Box::new(recording), retained, original),
                }
            }
        };
        Ok(PreparedInputs {
            name,
            app: inputs.app,
            config,
            source,
        })
    }
}

impl<C: Facet<'static>> PreparedInputs<'_, C> {
    /// True when only retained logical roots execute.
    pub fn isolated(&self) -> bool {
        matches!(self.source, Source::Isolated(..))
    }
    /// Resolved replay profile name.
    pub fn profile(&self) -> &str {
        self.name
    }
    /// Effective settings for device and reactor construction.
    pub fn config(&self) -> &C {
        &self.config
    }

    /// Compile the normal deployment after checking that the selection belongs to this profile.
    pub fn compile(self, deployment: Deployment<'_>) -> Result<CompiledApplication> {
        ensure!(
            std::ptr::eq(self.app, deployment.application),
            "foreign input deployment"
        );
        ensure!(
            !deployment.selection.has_explicit_roots()
                && deployment.capture.is_none()
                && matches!(deployment.playback, super::PlaybackPlan::Off),
            "conflicting input selection"
        );
        match self.source {
            Source::Isolated(recording, boundary) => {
                let selected: BTreeSet<_> = boundary
                    .cut
                    .observations
                    .iter()
                    .filter_map(|p| match p {
                        ObservationPoint::Delivery(port) => Some(port.to_canonical_string()),
                        _ => None,
                    })
                    .collect();
                let counts = recording
                    .streams()
                    .filter(|(path, _)| selected.contains(*path))
                    .map(|(path, count)| Ok((crate::builder::compiler::PortId::new(path)?, count)))
                    .collect::<Result<_>>()?;
                deployment
                    .indexed(&recording, &boundary)?
                    .compile_with_counts(Some(counts))
            }
            Source::Direct => deployment.compile(),
            Source::Record(capture) => deployment.record(*capture).compile(),
            Source::Replay(recording, retained, selected) => {
                let counts = recording
                    .streams()
                    .filter(|(path, _)| selected.contains(*path))
                    .map(|(path, count)| Ok((crate::builder::compiler::PortId::new(path)?, count)))
                    .collect::<Result<_>>()?;
                let mut compiled = deployment
                    .include_only(&retained)?
                    .replay_from(recording.as_ref())?
                    .compile_with_counts(Some(counts))?;
                if recording.storage_stop().is_some() {
                    compiled.external_stop(recording.reference().complete_boundary()?)?;
                }
                Ok(compiled)
            }
        }
    }
}
