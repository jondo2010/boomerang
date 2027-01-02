//! Resolve reference dependencies before substitution. Check only scheduler-accepted occurrences.
use super::*;
use crate::{
    builder::compiler::{ApplicationId, ObservationPoint, PortId},
    FeedbackPolicy, OnDifference, Recording, Stream,
};
use anyhow::{ensure, Context};
use boomerang_hosted::ReplayMonitor;
use boomerang_replay::{Checks, DependencyPath, RootLink, Streams};
use boomerang_runtime_types::image::PortIndex;
use std::collections::BTreeMap;

/// Replay a whole-root boundary through the reference horizon with strict feedback by default.
pub struct Replay<'a> {
    /// Complete source evidence.
    reference: &'a Recording,
    /// A root selection from the same declaration.
    boundary: Option<&'a Boundary<'a>>,
    /// Comparison selection preserves the first invalid selector until deployment.
    checks: Result<Checks<'a>>,
    /// Require compatible endpoints even when the candidate changes its nested graph.
    observations: Vec<(ObservationPoint, TypeId)>,
    /// Feedback verification policy.
    policy: Option<FeedbackPolicy>,
    /// Independent comparison behavior.
    on_difference: Option<OnDifference>,
}

impl<'a> From<&'a Recording> for Replay<'a> {
    fn from(reference: &'a Recording) -> Self {
        Self {
            reference,
            boundary: None,
            checks: Ok(Checks::new(reference)),
            observations: vec![],
            policy: None,
            on_difference: None,
        }
    }
}

impl<'a> Replay<'a> {
    /// Keep only these roots and supply every incoming cut edge from the recording.
    pub fn boundary(mut self, boundary: &'a Boundary<'a>) -> Self {
        if self.boundary.replace(boundary).is_some() {
            self.checks = Err(anyhow::anyhow!("duplicate replay boundary"));
        }
        self
    }
    /// Choose how feedback divergence affects delivery.
    pub fn feedback(mut self, policy: FeedbackPolicy) -> Self {
        self.policy = Some(policy);
        self
    }
    /// Compare the accepted occurrences of an additional typed observation.
    ///
    /// Strict and validated replay require a typed comparison for each feedback
    /// publication without a persistent binding. Use `.compare(&stream)` for
    /// these publications in an in-memory recording.
    pub fn compare<T: PartialEq + 'static>(mut self, stream: &Stream<T>) -> Self {
        self.checks = self.checks.and_then(|mut checks| {
            checks.compare(stream)?;
            Ok(checks)
        });
        self.observations
            .push((stream.point().clone(), TypeId::of::<T>()));
        self
    }
    /// Choose whether an explicit comparison stops execution. The default only reports differences.
    pub fn on_difference(mut self, on_difference: OnDifference) -> Self {
        self.on_difference = Some(on_difference);
        self
    }
}

/// Stable links in the same form for capture, preflight and conservative reconstruction.
pub(super) fn links(cut: &deferred::Boundary) -> Vec<RootLink> {
    cut.edges
        .iter()
        .map(|edge| RootLink {
            from: edge.from.clone(),
            to: edge.to.clone(),
            publication: edge.link.source().clone(),
            delivery: edge.link.destination().clone(),
            delay: crate::builder::compiler::connection_delay(edge.link.semantics()),
        })
        .collect()
}

impl Application {
    /// Project the declared root graph into stable identities for replay preflight.
    fn paths(
        &self,
        reference: &Recording,
        cut: &deferred::Boundary,
    ) -> Result<Vec<DependencyPath>> {
        let application = ApplicationId::new(self.name.as_str())?;
        let contracts: BTreeMap<_, _> = self
            .roots
            .contracts()
            .map(|(id, (name, version))| (id.clone(), (name.to_owned(), version)))
            .collect();
        reference.replay_paths(application, contracts, links(cut), &cut.roots)
    }
}

impl<'a> Deployment<'a> {
    /// Resolve strict file-backed verification against the same dependency graph as memory replay.
    #[cfg(feature = "mcap")]
    pub(super) fn indexed<C>(
        mut self,
        source: &'a boomerang_mcap::StreamingRecording<C>,
        boundary: &Boundary<'a>,
    ) -> Result<Self> {
        let reference = source.reference();
        let paths = self.application.paths(reference, &boundary.cut)?;
        let mut checks = Checks::new(reference);
        checks.verify_termination(source.storage_stop().is_some())?;
        let mut observations = Vec::new();
        for point in &boundary.cut.observations {
            if let ObservationPoint::Publication(port) = point {
                checks.publication(point.clone(), source.publication(port)?)?;
                observations.push((point.clone(), reference.payload_type(point)?));
            }
        }
        self.selection.include_only(&boundary.cut.roots)?;
        self.playback = PlaybackPlan::Isolated(
            source,
            Box::new(Setup {
                owner: boundary.streams,
                checks,
                observations,
                paths,
                providers: Default::default(),
                policy: FeedbackPolicy::Strict,
                on_difference: OnDifference::Stop,
                #[cfg(feature = "hosted-tracing")]
                span: diagnostics::attempt(),
            }),
        );
        Ok(self)
    }

    /// Resolve a single isolated replay. Excluded factories never run.
    ///
    /// Execution recordings require reference dependencies to establish delivery order.
    /// Use [`Self::replay_from`] for plain substitution with older recordings.
    /// Authored scenarios use conservative ordering from the declared topology.
    ///
    /// Run the compiled application with logical pacing. An earlier timeout limits
    /// verification inclusively without requesting shutdown. A callback error carries
    /// a [`crate::ReplayReport`] as typed context for `anyhow::Error::downcast_ref`.
    pub fn replay(self, replay: Replay<'a>) -> Result<Self> {
        #[cfg(feature = "hosted-tracing")]
        let span = diagnostics::attempt();
        #[cfg(feature = "hosted-tracing")]
        let _entered = span.enter();
        let result = self.resolve_replay(
            replay,
            #[cfg(feature = "hosted-tracing")]
            span.clone(),
        );
        #[cfg(feature = "hosted-tracing")]
        let result = result.inspect_err(diagnostics::reject);
        result
    }

    /// Resolve the policy before evidence checks so failures retain the caller's choices.
    fn resolve_replay(
        mut self,
        replay: Replay<'a>,
        #[cfg(feature = "hosted-tracing")] span: tracing::Span,
    ) -> Result<Self> {
        let (policy, on_difference) =
            boomerang_replay::verification_policy(replay.policy, replay.on_difference);
        #[cfg(feature = "hosted-tracing")]
        if tracing::enabled!(target: "boomerang::replay", tracing::Level::DEBUG) {
            tracing::debug!(target: "boomerang::replay", ?policy, feedback_source = diagnostics::origin(replay.policy.is_none()),
            comparisons = replay.observations.len(), comparison_source = diagnostics::origin(replay.observations.is_empty()),
            ?on_difference, action_source = diagnostics::origin(replay.on_difference.is_none()),
            "{}", match policy {
                FeedbackPolicy::Strict => "Stop at the first feedback divergence, even before delayed influence",
                FeedbackPolicy::Validated => "Continue recorded deliveries and mark affected feedback unverified",
                FeedbackPolicy::OpenLoop => "Supply recorded deliveries without feedback verification",
            });
            for (point, _) in &replay.observations {
                tracing::debug!(target: "boomerang::replay", stream = %point, "Require explicit comparison history");
            }
        }
        ensure!(
            !self.selection.has_explicit_roots() && matches!(self.playback, PlaybackPlan::Off),
            "replay conflicts with a previous root, source or horizon selection"
        );
        let boundary = replay.boundary.context("missing replay boundary")?;
        ensure!(
            std::ptr::eq(boundary.streams, &self.application.streams),
            "foreign replay boundary"
        );
        #[cfg(feature = "hosted-tracing")]
        if tracing::enabled!(target: "boomerang::replay", tracing::Level::DEBUG) {
            for (root, _) in self.application.roots.contracts() {
                tracing::debug!(target: "boomerang::replay", %root, "{}", if boundary.cut.roots.contains(root) { "Selected root" } else { "Excluded root" });
            }
        }
        let _horizon = replay.reference.complete_boundary()?;
        #[cfg(feature = "hosted-tracing")]
        tracing::debug!(target: "boomerang::replay", horizon = %_horizon, inclusive = replay.reference.scenario_horizon().is_none(),
            "Use the reference horizon by default. Only the application requests shutdown");
        let paths = self.application.paths(replay.reference, &boundary.cut)?;
        #[cfg(feature = "hosted-tracing")]
        if tracing::enabled!(target: "boomerang::replay", tracing::Level::DEBUG) {
            for path in &paths {
                tracing::debug!(target: "boomerang::replay", publication = %path.source, delivery = %path.target,
                    minimum_delays = ?path.delays, require_history = policy != FeedbackPolicy::OpenLoop,
                    "{}", if path.delays.is_empty() { "Immediate feedback. Order all possible producers before provider dispatch" } else { "Delayed feedback. Apply guaranteed delays in path order" });
            }
        }
        self.selection.include_only(&boundary.cut.roots)?;
        self.playback = PlaybackPlan::Isolated(
            replay.reference,
            Box::new(Setup {
                owner: boundary.streams,
                checks: replay.checks?,
                observations: replay.observations,
                paths,
                providers: Default::default(),
                policy,
                on_difference,
                #[cfg(feature = "hosted-tracing")]
                span,
            }),
        );
        Ok(self)
    }
}

/// Bind only after the compiler has resolved both reactions and storage slots.
pub(crate) struct Setup<'a> {
    /// Correlate provider compilation with preflight.
    #[cfg(feature = "hosted-tracing")]
    pub(super) span: tracing::Span,
    /// Reference declaration.
    owner: &'a Streams,
    /// Selected comparison operations.
    pub(super) checks: Checks<'a>,
    /// Candidate types for explicit observations.
    pub(super) observations: Vec<(ObservationPoint, TypeId)>,
    /// Ordering constraints apply even when feedback verification is off.
    pub(super) paths: Vec<DependencyPath>,
    /// Provider image keys.
    pub(crate) providers: deferred::RecordedProviders,
    /// Effective feedback policy.
    policy: FeedbackPolicy,
    /// Explicit comparison policy.
    on_difference: OnDifference,
}

impl Setup<'_> {
    /// Resolve every check against the accepted ports of this image.
    pub(crate) fn bind(self, ports: &BTreeMap<PortId, PortIndex>) -> Result<ReplayMonitor> {
        let deliveries = self.providers.deliveries;
        let validation = self.checks.bind(
            self.owner,
            ports,
            deliveries.values(),
            &self.paths,
            self.policy,
            self.on_difference,
        )?;
        Ok(ReplayMonitor::new(validation, deliveries, ports))
    }
}
