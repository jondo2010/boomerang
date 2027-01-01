//! Project recording selectors and bind incoming deliveries to typed Rust reactors.
use super::*;
use crate::{
    builder::compiler::{ObservationPoint, ReactorDeclaration, TopologyInput, TopologyOutput},
    CompiledApplication, PortPayload, Recording, Stream,
};
use anyhow::{ensure, Context};
use boomerang_replay::Streams;

/// Each input retains its typed installer on its own declaration, separate from the history.
pub(super) type Adapter = std::sync::OnceLock<DeliveryInstaller>;

/// Typed replacement for an incoming logical connection.
pub(super) type DeliveryInstaller =
    fn(&mut TopologyBuilder, &Recording, &Streams, &str, &str, &str) -> Result<()>;

/// Adapt a declared payload to the hosted input provider.
pub(super) fn install_delivery<T: PortPayload>(
    builder: &mut TopologyBuilder,
    reference: &Recording,
    streams: &Streams,
    source: &str,
    path: &str,
    name: &str,
) -> Result<()> {
    let destination = builder.ports(path)?.input::<T>(name)?;
    let events = reference.hosted_delivery::<T>(streams, destination.id())?;
    #[cfg(feature = "hosted-tracing")]
    tracing::debug!(target: "boomerang::replay", delivery = %destination.id(),
        silent = events.next_tag().is_none(),
        "Substitute complete delivery history at original tags. Connection delay already applied");
    let output = provider::install::<T>(builder, source, events)?;
    builder.connect(&output, &destination)
}

/// Optional per-deployment recording choices.
#[derive(Default)]
pub(super) struct Selection<'a> {
    /// Required inputs from a completed run.
    pub(super) input: Option<&'a Recording>,
    /// Selected output histories.
    output: Option<crate::Capture>,
    /// Independent exclusive verification limit.
    pub(super) guard: Option<crate::Tag>,
    /// An explicit legacy root selection conflicts with isolated replay.
    pub(super) selected: bool,
    /// Validation and provider ordering for the new builder.
    pub(super) validation: Option<validation::Setup<'a>>,
}

#[cfg(feature = "persistence")]
impl boomerang_replay::Declarations for DeferredApplication {
    fn declarations(&self) -> boomerang_replay::DeclarationView<'_> {
        self.streams.declarations()
    }
}

impl DeferredBuilder {
    /// Retain typed persistence only when the payload opts in.
    fn observation<T: PortPayload>(&self, point: ObservationPoint) -> Result<Stream<T>> {
        #[cfg(feature = "persistence")]
        if let Some(codec) = T::persistence() {
            return self.streams.declare(point, T::KEY.as_str(), codec);
        }
        Ok(self.streams.stream(point))
    }

    /// Select accepted deliveries after the incoming connection delay.
    pub fn record_delivery<T: PortPayload + Clone + Send + Sync>(
        &self,
        port: &TopologyInput<T>,
    ) -> Result<Stream<T>> {
        self.draft
            .input(port)?
            .get_or_init(|| install_delivery::<T>);
        self.observation(ObservationPoint::Delivery(port.id().clone()))
    }

    /// Select accepted output publications before downstream propagation.
    pub fn record_publication<T: PortPayload + Clone + Send + Sync>(
        &self,
        port: &TopologyOutput<T>,
    ) -> Result<Stream<T>> {
        self.draft.output(port)?;
        self.observation(ObservationPoint::Publication(port.id().clone()))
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
        self.recording.output = Some(recording);
        self
    }

    /// Supply each incoming cut edge from its complete destination history.
    pub fn replay_from(mut self, reference: &'a Recording) -> Result<Self> {
        reference.complete_boundary()?;
        ensure!(
            self.recording.input.replace(reference).is_none(),
            "duplicate replay source"
        );
        Ok(self)
    }

    /// Guard replay at the scenario horizon or the recorded application shutdown.
    pub fn guard_termination(mut self, reference: &Recording) -> Result<Self> {
        ensure!(
            self.recording.validation.is_none(),
            "replay already selected a horizon"
        );
        let boundary = reference
            .scenario_horizon()
            .map_or_else(|| reference.requested_boundary(), Ok)?;
        ensure!(
            self.recording.guard.replace(boundary).is_none(),
            "duplicate verification limit"
        );
        Ok(self)
    }

    /// Resolve all selected roots and input providers before compiling a new static program.
    pub fn compile(self) -> Result<CompiledApplication> {
        #[cfg(feature = "hosted-tracing")]
        if self.recording.input.is_some() || self.recording.output.is_some() {
            let _attempt = self
                .recording
                .validation
                .as_ref()
                .map_or_else(diagnostics::attempt, |setup| setup.span.clone())
                .entered();
            return self.compile_selection().inspect_err(diagnostics::reject);
        }
        self.compile_selection()
    }

    /// Bind observations and replay providers to the resolved image.
    fn compile_selection(mut self) -> Result<CompiledApplication> {
        let application = self.application;
        let selection = std::mem::take(&mut self.recording);
        let reference = selection
            .output
            .as_ref()
            .map(|_| self.selection.boundary())
            .transpose()?;
        let mut validation = selection.validation;
        let mut providers = 0;
        let mut builder = self.expand(|builder, edge| {
            let reference = selection
                .input
                .with_context(|| format!("missing delivery for {}", edge.destination))?;
            let install = edge
                .adapter
                .get()
                .with_context(|| format!("missing recorded delivery at {}", edge.destination))?;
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
            install(
                builder,
                reference,
                &application.streams,
                &source,
                edge.path,
                edge.input,
            )
        })?;
        ensure!(
            selection.input.is_none() || providers > 0,
            "replay requires an incoming delivery boundary"
        );
        let instances = std::mem::take(&mut builder.instances_by_path);
        let mut graph = builder.finish()?;
        let check = |point: &ObservationPoint, ty| {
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
        let capture = match selection.output.zip(reference) {
            Some((recording, reference)) => {
                let recording =
                    recording.with_dependencies(application.dependencies(&graph, reference)?)?;
                Some(recording.resolve(&application.streams, selection.guard, check)?)
            }
            None => {
                ensure!(
                    selection.guard.is_none(),
                    "termination verification requires capture"
                );
                None
            }
        };
        graph.inputs.replay = selection.input.is_some();
        graph.compile_observed(capture, validation)
    }
}

impl DeferredApplication {
    /// Preserve original cuts alongside the graph that supplied this execution.
    fn dependencies(
        &self,
        graph: &crate::ConfiguredGraph,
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
