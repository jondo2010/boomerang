//! Resolve reference dependencies before substitution. Check only scheduler-accepted occurrences.
use super::*;
use crate::{
    builder::compiler::{ApplicationId, ObservationPoint, PortId},
    FeedbackPolicy, OnDifference, Recording, ReplayStop, Stream, Tag,
};
use anyhow::{ensure, Context};
use boomerang_hosted::CaptureBinding;
use boomerang_replay::{Checks, Decision, DependencyPath, Recorder, RootLink, Streams, Validation};
use boomerang_runtime::{
    error::ExecutionError,
    sched::machine::{Accepted, Terminal, Verification},
};
use boomerang_runtime_types::image::{PortIndex, ReactionIndex};
use std::{
    any::Any,
    collections::BTreeMap,
    ops::{Bound, ControlFlow},
    time::Duration,
};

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

impl DeferredApplication {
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
        let policy = replay.policy.unwrap_or_default();
        let on_difference = replay.on_difference.unwrap_or_default();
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
            !self.recording.selected
                && self.recording.input.is_none()
                && self.recording.guard.is_none(),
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
        self.recording.input = Some(replay.reference);
        self.recording.validation = Some(Setup {
            owner: boundary.streams,
            checks: replay.checks?,
            observations: replay.observations,
            paths,
            providers: Default::default(),
            policy,
            on_difference,
            #[cfg(feature = "hosted-tracing")]
            span,
        });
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
    checks: Checks<'a>,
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
    pub(crate) fn bind(self, ports: &BTreeMap<PortId, PortIndex>) -> Result<Monitor> {
        let deliveries = self.providers.deliveries;
        let validation = self.checks.bind(
            self.owner,
            ports,
            deliveries.values(),
            &self.paths,
            self.policy,
            self.on_difference,
        )?;
        Ok(Monitor {
            #[cfg(feature = "hosted-tracing")]
            span: self.span,
            #[cfg(feature = "hosted-tracing")]
            trace: diagnostics::Deliveries::bind(ports, deliveries.values()),
            validation,
            deliveries,
            recording: None,
            decision: Decision::Continue,
            stop: ReplayStop::Incomplete,
            limit: None,
            error: None,
        })
    }
}

/// Borrowed by execution so a callback failure cannot drop partial evidence.
pub(crate) struct Monitor {
    /// Correlate scheduler decisions with preflight.
    #[cfg(feature = "hosted-tracing")]
    pub(crate) span: tracing::Span,
    /// Optional delivery occurrence counters.
    #[cfg(feature = "hosted-tracing")]
    trace: diagnostics::Deliveries,
    /// Bound histories and partial diagnostics.
    validation: Validation,
    /// Provider dispatch points after all possible immediate producers.
    deliveries: BTreeMap<ReactionIndex, PortId>,
    /// Independent candidate recording.
    recording: Option<Box<Recorder>>,
    /// Decision for the latest accepted event.
    decision: Decision,
    /// Verification or application terminal reason.
    stop: ReplayStop,
    /// Earlier explicit execution cutoff.
    limit: Option<Tag>,
    /// Preserve validation diagnostics across the scheduler error interface.
    error: Option<anyhow::Error>,
}

impl Monitor {
    /// Keep application timeouts separate from the reference horizon and shutdown.
    pub(crate) fn prepare(&mut self, recording: Option<Box<Recorder>>, timeout: Option<Duration>) {
        self.recording = recording;
        self.limit = timeout
            .map(|t| Tag::new(t, 0))
            .filter(|t| *t < self.validation.report().horizon);
        #[cfg(feature = "hosted-tracing")]
        tracing::debug!(target: "boomerang::replay", effective_limit = ?self.verification_limit(), ?timeout,
            capture = self.recording.is_some(), "{}", if self.limit.is_some() { "Earlier explicit timeout limits verification" } else { "Verify through reference coverage" });
    }
    /// Attach typed diagnostics even when execution drops its bindings on error.
    pub(crate) fn outcome(
        self,
        result: Result<crate::runtime::Run>,
    ) -> Result<crate::runtime::Run> {
        match result {
            Ok(mut run) => {
                run.recording = self.recording;
                run.report = Some(Box::new(self.validation.finish(self.stop)));
                Ok(run)
            }
            Err(error) => Err(self
                .error
                .unwrap_or(error)
                .context(self.validation.finish(ReplayStop::Failure))),
        }
    }

    /// Include a silent terminal tag without claiming that a callback ran there.
    fn through(&mut self, tag: Tag) -> Result<Decision> {
        match tag.shutdown_successor() {
            Ok(next) => self.validation.before_advance(next),
            Err(_) => self.validation.complete_tag(tag),
        }
    }

    /// Check silence at proven boundaries only.
    fn check(&mut self, point: Verification) -> Result<Decision> {
        match point {
            Verification::Accepted => Ok(self.decision),
            Verification::BeforeAdvance(tag) => self.validation.before_advance(tag),
            Verification::BeforeDispatch(reaction, tag) => match self.deliveries.get(&reaction) {
                Some(port) => {
                    let decision = self.validation.complete_producers(port, tag)?;
                    #[cfg(feature = "hosted-tracing")]
                    tracing::trace!(target: "boomerang::replay", delivery = %port, %tag, ?decision,
                        "Checked for absent immediate prerequisites before provider dispatch");
                    Ok(decision)
                }
                None => Ok(Decision::Continue),
            },
            Verification::Complete(tag) => self.validation.complete_tag(tag),
            Verification::Limit => {
                self.stop = if self.limit.is_some() {
                    ReplayStop::Limit
                } else {
                    ReplayStop::Horizon
                };
                match self.verification_limit() {
                    Bound::Included(tag) => self.through(tag),
                    Bound::Excluded(tag) => self.validation.before_advance(tag),
                    Bound::Unbounded => unreachable!(),
                }
            }
        }
    }
    /// Resolve the earlier explicit limit or the complete source interval.
    fn verification_limit(&self) -> Bound<Tag> {
        let report = self.validation.report();
        if let Some(t) = self.limit {
            Bound::Included(t)
        } else if report.inclusive {
            Bound::Included(report.horizon)
        } else {
            Bound::Excluded(report.horizon)
        }
    }
    /// Preserve the specific verification failure for the hosted error.
    fn failure(&mut self, error: anyhow::Error) -> ExecutionError {
        self.error.get_or_insert(error);
        ExecutionError::Invocation
    }
}

impl CaptureBinding for &mut Monitor {
    const ENABLED: bool = true;
    const VERIFY: bool = true;
    fn verification_limit(&self) -> Bound<Tag> {
        Monitor::verification_limit(self)
    }
    fn accepted<'a>(
        &mut self,
        event: Accepted,
        value: impl FnOnce(PortIndex) -> Result<&'a dyn Any, ExecutionError>,
    ) -> Result<(), ExecutionError> {
        if let Accepted::Port(port, tag) = event {
            #[cfg(feature = "hosted-tracing")]
            if self.decision == Decision::Continue {
                self.trace.accepted(port, tag);
            }
            self.decision = self
                .validation
                .accept_and_capture(port, tag, value(port)?, self.recording.as_deref_mut())
                .map_err(|e| self.failure(e))?;
            return Ok(());
        }
        if let Accepted::End(Terminal::Graceful, Some(tag)) = event {
            self.stop = if self.through(tag).map_err(|e| self.failure(e))? == Decision::Stop {
                ReplayStop::Verification
            } else {
                ReplayStop::Shutdown
            };
        }
        if let Some(recording) = &mut self.recording {
            recording.accepted(event, value)?;
        }
        Ok(())
    }
    fn verify(&mut self, point: Verification) -> Result<ControlFlow<()>, ExecutionError> {
        match self.check(point).map_err(|e| self.failure(e))? {
            Decision::Continue => Ok(ControlFlow::Continue(())),
            Decision::Stop => {
                self.stop = ReplayStop::Verification;
                Ok(ControlFlow::Break(()))
            }
        }
    }
}
