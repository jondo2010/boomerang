//! Project recording selectors and bind incoming deliveries to typed Rust reactors.
use super::*;
use crate::{
    builder::compiler::{ObservationPoint, ReactorDeclaration, TopologyInput, TopologyOutput},
    CompiledApplication, PortPayload, Recording, Stream,
};
use anyhow::{ensure, Context};
use boomerang_replay::{Prefetch, Streams};
use std::sync::Arc;

/// Complete input history accepted by a hosted deployment.
pub trait ReplaySource: boomerang_replay::DeliverySource + sealed::Source {}
/// Only framework storage adapters supply recorded deliveries.
mod sealed {
    /// A framework-owned memory or indexed source.
    pub trait Source {}
    impl Source for crate::Recording {}
    #[cfg(feature = "mcap")]
    impl<C> Source for boomerang_mcap::StreamingRecording<C> {}
}
impl ReplaySource for Recording {}
#[cfg(feature = "mcap")]
impl<C> ReplaySource for boomerang_mcap::StreamingRecording<C> {}

/// Each input retains its typed installer on its own declaration, separate from the history.
pub(super) type Adapter = std::sync::OnceLock<DeliveryInstaller>;

/// Typed replacement for an incoming logical connection.
pub(super) type DeliveryInstaller = fn(
    &mut TopologyBuilder,
    &dyn boomerang_replay::DeliverySource,
    &Streams,
    &str,
    &str,
    &str,
) -> Result<Option<Arc<dyn Prefetch>>>;

/// Adapt a declared payload to the hosted input provider.
pub(super) fn install_delivery<T: PortPayload>(
    builder: &mut TopologyBuilder,
    reference: &dyn boomerang_replay::DeliverySource,
    streams: &Streams,
    source: &str,
    path: &str,
    name: &str,
) -> Result<Option<Arc<dyn Prefetch>>> {
    let destination = builder.ports(path)?.input::<T>(name)?;
    let events = reference.cursor(streams, destination.id(), TypeId::of::<T>())?;
    let prefetch = events.prefetch();
    #[cfg(feature = "hosted-tracing")]
    tracing::debug!(target: "boomerang::replay", delivery = %destination.id(),
        indexed = prefetch.is_some(),
        "Substitute complete delivery history at original tags. Connection delay already applied");
    let output = provider::install::<T>(builder, source, events)?;
    builder.connect(&output, &destination)?;
    Ok(prefetch)
}

#[cfg(feature = "persistence")]
impl boomerang_replay::Declarations for Application {
    fn declarations(&self) -> boomerang_replay::DeclarationView<'_> {
        self.streams.declarations()
    }
}

impl ApplicationBuilder {
    /// Retain typed persistence only when the payload opts in.
    fn observation<T: PortPayload>(&self, point: ObservationPoint) -> Result<Stream<T>> {
        #[cfg(feature = "persistence")]
        if let Some(codec) = T::persistence() {
            return self.mode.streams.declare(point, T::KEY.as_str(), codec);
        }
        Ok(self.mode.streams.stream(point))
    }

    /// Select accepted deliveries after the incoming connection delay.
    pub fn record_delivery<T: PortPayload + Clone + Send + Sync>(
        &self,
        port: &TopologyInput<T>,
    ) -> Result<Stream<T>> {
        self.mode
            .draft
            .input(port)?
            .get_or_init(|| install_delivery::<T>);
        self.observation(ObservationPoint::Delivery(port.id().clone()))
    }

    /// Select accepted output publications before downstream propagation.
    pub fn record_publication<T: PortPayload + Clone + Send + Sync>(
        &self,
        port: &TopologyOutput<T>,
    ) -> Result<Stream<T>> {
        self.mode.draft.output(port)?;
        self.observation(ObservationPoint::Publication(port.id().clone()))
    }

    /// Observe effective transitions of the named reactor mode group.
    #[cfg(feature = "persistence")]
    pub fn record_mode(&self, path: &str, group: &str) -> Result<Stream<String>> {
        let port = ReactorDeclaration::port_id(path, group)?;
        self.mode.streams.declare(
            ObservationPoint::Publication(port),
            "boomerang/mode/v1",
            crate::PayloadCodec::of::<String>(),
        )
    }
    /// Select a compact persistent representation of this publication.
    #[cfg(feature = "persistence")]
    pub fn project_publication<T: PortPayload, E: crate::Projection<T>>(
        &mut self,
        port: &TopologyOutput<T>,
    ) -> Result<Stream<T>> {
        self.mode.draft.output(port)?;
        self.mode
            .streams
            .project::<T, E>(ObservationPoint::Publication(port.id().clone()))
    }

    /// Select a compact persistent representation of a nested publication.
    #[cfg(feature = "persistence")]
    pub fn project_publication_at<T: PortPayload, E: crate::Projection<T>>(
        &mut self,
        path: &str,
        name: &str,
    ) -> Result<Stream<T>> {
        self.mode
            .streams
            .project::<T, E>(ObservationPoint::Publication(ReactorDeclaration::port_id(
                path, name,
            )?))
    }

    /// Select a nested public output. Compilation checks the path and payload after expansion.
    pub fn record_publication_at<T: PortPayload + Clone + Send + Sync>(
        &self,
        path: &str,
        name: &str,
    ) -> Result<Stream<T>> {
        let id = ReactorDeclaration::port_id(path, name)?;
        self.observation(ObservationPoint::Publication(id))
    }
}

impl<'a> Deployment<'a> {
    /// Select capture capabilities for this run only.
    pub fn record(mut self, recording: crate::Capture) -> Self {
        self.capture = Some(recording);
        self
    }

    /// Supply each incoming cut edge from its complete destination history.
    ///
    /// Native pacing permits physical inputs and effects. Only the substituted
    /// deliveries retain their recorded values and logical tags. Logical pacing
    /// and termination verification require a schedule without physical influences.
    pub fn replay_from(mut self, reference: &'a dyn ReplaySource) -> Result<Self> {
        self.playback = self.playback.deliveries(reference)?;
        Ok(self)
    }

    /// Guard replay at the scenario horizon or the recorded application shutdown.
    pub fn guard_termination(mut self, reference: &Recording) -> Result<Self> {
        self.playback = self.playback.guard(reference)?;
        Ok(self)
    }

    /// Resolve all selected roots and input providers before compiling a new static program.
    pub fn compile(self) -> Result<CompiledApplication> {
        self.compile_with_counts(None)
    }

    /// Enable completeness checks only for a prepared input profile.
    pub(super) fn compile_with_counts(
        self,
        counts: Option<std::collections::BTreeMap<crate::builder::compiler::PortId, u64>>,
    ) -> Result<CompiledApplication> {
        #[cfg(feature = "hosted-tracing")]
        if !matches!(self.playback, PlaybackPlan::Off) || self.capture.is_some() {
            let _attempt = match &self.playback {
                PlaybackPlan::Isolated(_, setup) => setup.span.clone(),
                _ => diagnostics::attempt(),
            }
            .entered();
            return self
                .compile_selection(counts)
                .inspect_err(diagnostics::reject);
        }
        self.compile_selection(counts)
    }

    /// Bind observations and replay providers to the resolved image.
    fn compile_selection(
        mut self,
        counts: Option<std::collections::BTreeMap<crate::builder::compiler::PortId, u64>>,
    ) -> Result<CompiledApplication> {
        let application = self.application;
        let output = self.capture.take();
        let mode = self.playback.mode(output.is_some())?;
        let input = self.playback.source();
        let reference = output
            .as_ref()
            .map(|_| self.selection.boundary())
            .transpose()?;
        let mut validation = match std::mem::take(&mut self.playback) {
            PlaybackPlan::Isolated(_, setup) => Some(*setup),
            _ => None,
        };
        let mut providers = 0;
        let mut workers = Vec::new();
        if let Some(setup) = &validation {
            workers.extend(setup.checks.workers());
        }
        let mut builder = self.expand(
            TopologyBuilder::immediate(&application.name)?,
            |builder, edge| {
                let reference =
                    input.with_context(|| format!("missing delivery for {}", edge.destination))?;
                let install = edge.adapter.get().with_context(|| {
                    format!("missing recorded delivery at {}", edge.destination)
                })?;
                let source = application
                    .roots
                    .available_name(format!("recorded_{providers}"))?;
                providers += 1;
                if let Some(setup) = &mut validation {
                    let prerequisites = setup
                        .paths
                        .iter()
                        .filter(|path| path.delays.is_empty() && &path.target == edge.destination)
                        .map(|path| path.source.clone())
                        .collect();
                    setup.providers.sources.push(deferred::RecordedProvider {
                        reaction: provider::delivery_reaction(&source)?,
                        delivery: edge.destination.clone(),
                        prerequisites,
                    });
                }
                if let Some(worker) = install(
                    builder,
                    reference,
                    &application.streams,
                    &source,
                    edge.path,
                    edge.input,
                )? {
                    workers.push(worker);
                }
                Ok(())
            },
        )?;
        ensure!(
            input.is_none() || providers > 0,
            "replay requires an incoming delivery boundary"
        );
        let instances = std::mem::take(&mut builder.mode.instances_by_path);
        let mut graph = builder.finish()?;
        #[cfg(feature = "persistence")]
        let mut groups = std::collections::BTreeSet::new();
        #[allow(unused_mut)]
        let mut check = |point: &ObservationPoint, ty| {
            #[cfg(feature = "persistence")]
            if ty == TypeId::of::<String>() && application.streams.is_mode(point) {
                groups.insert(point.port().clone());
                return Ok(());
            }
            ensure!(
                instances
                    .values()
                    .any(|instance| instance.ports.supports_observation(point, ty)),
                "missing or incompatible observation at {point}"
            );
            Ok(())
        };
        if let Some(setup) = &validation {
            for (point, ty) in &setup.observations {
                check(point, *ty)?;
            }
        }
        let capture = match output.zip(reference) {
            Some((recording, reference)) => {
                let recording =
                    recording.with_dependencies(application.dependencies(&graph, reference)?)?;
                Some(recording.resolve(&application.streams, mode.guard(), check)?)
            }
            None => None,
        };
        #[cfg(feature = "persistence")]
        {
            graph.inputs.groups = groups;
        }
        graph.inputs.workers = workers;
        graph.inputs.replay = mode;
        graph.compile_observed(capture, validation, counts)
    }
}

impl Application {
    /// Preserve original cuts alongside the graph that supplied this execution.
    fn dependencies(
        &self,
        graph: &crate::ConfiguredTopology,
        reference: deferred::Boundary,
    ) -> Result<boomerang_replay::DependencySummary> {
        use boomerang_replay::{DependencyPath, DependencySummary};
        let relations = reference
            .relations(graph.topology())?
            .into_iter()
            .map(|relation| DependencyPath {
                source: relation.input,
                target: relation.output,
                delays: relation.delays,
            })
            .collect();
        let implementations = graph
            .selections
            .iter()
            .filter(|binding| {
                // Auxiliary playback reactors have no declared root.
                reference.roots.iter().any(|root| {
                    binding
                        .component()
                        .path()
                        .segments()
                        .starts_with(root.path().segments())
                })
            })
            .map(|binding| {
                (
                    binding.component().clone(),
                    binding.implementation().clone(),
                )
            })
            .collect();
        Ok(DependencySummary {
            application: graph.topology().application_id().clone(),
            contracts: self
                .roots
                .contracts()
                .map(|(id, (name, version))| (id.clone(), (name.to_owned(), version)))
                .collect(),
            implementations,
            links: validation::links(&reference),
            roots: reference.roots,
            relations,
        })
    }
}
