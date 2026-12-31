//! Project recording selectors and bind incoming deliveries to typed Rust reactors.
use super::*;
use crate::{
    builder::compiler::{ObservationPoint, ReactorDeclaration, TopologyInput, TopologyOutput},
    CompiledApplication, PortPayload, Recording, Stream,
};
use anyhow::{ensure, Context};
use boomerang_replay::Streams;

/// Each input retains its typed installer on its own declaration, separate from the history.
pub(super) type Adapter = std::sync::OnceLock<
    fn(&mut TopologyBuilder, &Recording, &Streams, &str, &str, &str) -> Result<()>,
>;

/// Optional per-deployment recording choices.
#[derive(Default)]
pub(super) struct Selection<'a> {
    /// Required inputs from a completed run.
    input: Option<&'a Recording>,
    /// Selected output histories.
    output: Option<crate::Capture>,
    /// Independent exclusive verification limit.
    guard: Option<crate::Tag>,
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
        self.draft.input(port)?.get_or_init(|| {
            |builder, reference, streams, source, path, name| {
                let destination = builder.ports(path)?.input::<T>(name)?;
                let events = reference.delivery::<T>(streams, destination.id())?;
                let output = provider::install(builder, source, events)?;
                builder.connect(&output, &destination)
            }
        });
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
    pub fn compile(mut self) -> Result<CompiledApplication> {
        let application = self.application;
        let selection = std::mem::take(&mut self.recording);
        let mut providers = 0;
        let builder = self.expand(|builder, edge| {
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
        let capture = match selection.output {
            Some(recording) => {
                Some(
                    recording.resolve(&application.streams, selection.guard, |point, ty| {
                        ensure!(
                            builder
                                .instances_by_path
                                .values()
                                .any(|instance| instance.ports.supports_observation(point, ty)),
                            "missing or incompatible observation at {point}"
                        );
                        Ok(())
                    })?,
                )
            }
            None => {
                ensure!(
                    selection.guard.is_none(),
                    "termination verification requires capture"
                );
                None
            }
        };
        let mut graph = builder.finish()?;
        graph.inputs.replay = selection.input.is_some();
        graph.compile_observed(capture)
    }
}
