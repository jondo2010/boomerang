//! Bind isolated verification to accepted scheduler events.
use crate::CaptureBinding;
use anyhow::Result;
use boomerang_identity::PortId;
use boomerang_replay::{Decision, Recorder, ReplayReport, ReplayStop, Validation};
use boomerang_runtime::{
    error::ExecutionError,
    sched::machine::{Accepted, Terminal, Verification},
    time::Tag,
};
use boomerang_runtime_types::image::{PortIndex, ReactionIndex};
use std::{
    any::Any,
    collections::BTreeMap,
    ops::{Bound, ControlFlow},
    time::Duration,
};

#[cfg(feature = "diagnostics")]
/// Track accepted deliveries only when the active subscriber requests them.
mod diagnostics {
    use super::*;
    use tracing::{enabled, trace, Level};
    /// Replay diagnostics filter.
    const TARGET: &str = "boomerang::replay";
    /// Keep occurrence numbers only for accepted boundary deliveries. Several endpoints can share a slot.
    #[derive(Default)]
    pub(super) struct Deliveries(BTreeMap<PortIndex, Vec<(PortId, usize)>>);

    impl Deliveries {
        /// Avoid allocation and identity copies when the subscriber only needs decisions.
        pub(super) fn bind<'a>(
            ports: &BTreeMap<PortId, PortIndex>,
            deliveries: impl Iterator<Item = &'a PortId>,
        ) -> Self {
            let mut result = Self::default();
            if enabled!(target: TARGET, Level::TRACE) {
                for id in deliveries {
                    if let Some(&slot) = ports.get(id) {
                        result.0.entry(slot).or_default().push((id.clone(), 0));
                    }
                }
            }
            result
        }

        /// Count only transfers that reached the scheduler acceptance boundary.
        pub(super) fn accepted(&mut self, slot: PortIndex, tag: Tag) {
            if let Some(streams) = self.0.get_mut(&slot) {
                for (delivery, count) in streams {
                    *count += 1;
                    trace!(target: TARGET, delivery = %delivery, %tag, occurrence = *count, "Accepted recorded delivery");
                }
            }
        }
    }
}
/// Borrowed by execution so a callback failure cannot drop partial evidence.
pub struct ReplayMonitor {
    /// Independent accepted delivery totals for indexed profiles.
    counts: Option<Box<DeliveryReport>>,
    /// Correlate scheduler decisions with preflight.
    #[cfg(feature = "diagnostics")]
    pub span: tracing::Span,
    /// Optional delivery occurrence counters.
    #[cfg(feature = "diagnostics")]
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
    /// Effective verification boundary and its terminal reason.
    limit: (Bound<Tag>, ReplayStop),
    /// Preserve validation diagnostics across the scheduler error interface.
    error: Option<anyhow::Error>,
}

impl ReplayMonitor {
    /// Bind the resolved provider order to the candidate schedule.
    pub fn new(
        validation: Validation,
        deliveries: BTreeMap<ReactionIndex, PortId>,
        _ports: &BTreeMap<PortId, PortIndex>,
    ) -> Self {
        Self {
            #[cfg(feature = "diagnostics")]
            span: tracing::Span::current(),
            #[cfg(feature = "diagnostics")]
            trace: diagnostics::Deliveries::bind(_ports, deliveries.values()),
            counts: None,
            limit: validation.report().verification_limit(None),
            validation,
            deliveries,
            recording: None,
            decision: Decision::Continue,
            stop: ReplayStop::Incomplete,

            error: None,
        }
    }

    /// Attach counters for the selected delivery subset.
    pub fn count_inputs(&mut self, counts: Option<Box<DeliveryReport>>) {
        self.counts = counts;
    }
    /// Keep application timeouts separate from the reference horizon and shutdown.
    pub fn prepare(&mut self, recording: Option<Box<Recorder>>, timeout: Option<Duration>) {
        self.recording = recording;
        self.limit = self.validation.report().verification_limit(timeout);
        #[cfg(feature = "diagnostics")]
        tracing::debug!(target: "boomerang::replay", effective_limit = ?self.verification_limit(), ?timeout,
            capture = self.recording.is_some(), "{}", if self.limit.1 == ReplayStop::Limit { "Earlier explicit timeout limits verification" } else { "Verify through reference coverage" });
    }
    /// Attach typed diagnostics even when execution drops its bindings on error.
    pub fn outcome<R>(
        self,
        result: Result<R>,
        attach: impl FnOnce(&mut R, Option<Box<Recorder>>, ReplayReport),
    ) -> Result<R> {
        match result {
            Ok(mut run) => {
                if self.validation.cutoff().is_some() && self.stop != ReplayStop::Verification {
                    anyhow::ensure!(
                        self.stop == ReplayStop::Shutdown,
                        "indexed replay did not complete shutdown"
                    );
                    if let Some(counts) = &self.counts {
                        counts.check_completion(Terminal::Graceful)?;
                    }
                }
                let mut report = self.validation.finish(self.stop);
                if let Some(counts) = self.counts {
                    for (port, n) in counts.streams() {
                        report.matched.insert(
                            boomerang_identity::ObservationPoint::Delivery(port.clone()),
                            n,
                        );
                    }
                }
                attach(&mut run, self.recording, report);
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
                    #[cfg(feature = "diagnostics")]
                    tracing::trace!(target: "boomerang::replay", delivery = %port, %tag, ?decision,
                        "Checked for absent immediate prerequisites before provider dispatch");
                    Ok(decision)
                }
                None => Ok(Decision::Continue),
            },
            Verification::Complete(tag) => self.validation.complete_tag(tag),
            Verification::Limit => {
                self.stop = self.limit.1;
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
        self.limit.0
    }
    /// Preserve the specific verification failure for the hosted error.
    fn failure(&mut self, error: anyhow::Error) -> ExecutionError {
        self.error.get_or_insert(error);
        ExecutionError::Invocation
    }
}

impl CaptureBinding for &mut ReplayMonitor {
    const ENABLED: bool = true;
    const VERIFY: bool = true;
    fn guard(&self) -> Option<Tag> {
        self.validation.cutoff()
    }
    fn verification_limit(&self) -> Bound<Tag> {
        ReplayMonitor::verification_limit(self)
    }
    fn accepted<'a>(
        &mut self,
        event: Accepted,
        value: impl FnOnce(PortIndex) -> Result<&'a dyn Any, ExecutionError>,
    ) -> Result<(), ExecutionError> {
        if let Accepted::Stop(request, tag) = event {
            self.validation
                .accepted_stop(tag, request)
                .map_err(|e| self.failure(e))?;
        }
        if let Accepted::Port(port, tag) = event {
            if let Some(counts) = self.counts.as_deref_mut() {
                counts.count(port);
            }
            #[cfg(feature = "diagnostics")]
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
                self.validation
                    .check_end(tag)
                    .map_err(|e| self.failure(e))?;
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

/// Counts for an indexed playback boundary, grouped by scheduler slot.
#[derive(Debug, Default)]
pub struct DeliveryReport {
    /// Actual terminal tag after drain.
    boundary: Option<Tag>,
    /// External storage cutoff for footage replay.
    cutoff: Option<Tag>,
    /// An aliased slot can feed multiple declared input paths.
    slots: BTreeMap<PortIndex, Vec<Delivery>>,
}

/// Expected and accepted occurrences of a single input.
#[derive(Debug)]
struct Delivery {
    /// Stable input identity.
    port: PortId,
    /// Validated file extent.
    expected: u64,
    /// Occurrences accepted through shutdown.
    accepted: u64,
}

impl DeliveryReport {
    /// Effective terminal tag reported by the scheduler.
    pub fn boundary(&self) -> Option<Tag> {
        self.boundary
    }
    /// Replay a validated external stop without injecting an application command.
    pub fn external_stop(&mut self, cutoff: Tag) {
        self.cutoff = Some(cutoff);
    }
    /// Bind each input once before the first scheduler turn.
    #[doc(hidden)]
    pub fn bind(
        ports: &BTreeMap<PortId, PortIndex>,
        expected: BTreeMap<PortId, u64>,
    ) -> Result<Self> {
        let mut report = Self::default();
        for (port, expected) in expected {
            let slot = ports
                .get(&port)
                .ok_or_else(|| anyhow::anyhow!("missing input {port}"))?;
            report.slots.entry(*slot).or_default().push(Delivery {
                port,
                expected,
                accepted: 0,
            });
        }
        Ok(report)
    }

    /// Count aliases at the same accepted slot.
    fn count(&mut self, port: PortIndex) {
        if let Some(deliveries) = self.slots.get_mut(&port) {
            for d in deliveries {
                d.accepted += 1;
            }
        }
    }
    /// Return accepted occurrences for each input, including silent streams.
    pub fn streams(&self) -> impl Iterator<Item = (&PortId, u64)> {
        self.slots.values().flatten().map(|d| (&d.port, d.accepted))
    }

    /// Check final evidence only after all readers have joined.
    #[doc(hidden)]
    pub fn check_completion(&self, terminal: Terminal) -> Result<()> {
        anyhow::ensure!(
            terminal == Terminal::Graceful,
            "input replay ended with {terminal:?}"
        );
        if let Some(cutoff) = self.cutoff {
            anyhow::ensure!(
                self.boundary == Some(cutoff),
                "expected storage cutoff {cutoff}, got {:?}",
                self.boundary
            );
        }
        for d in self.slots.values().flatten() {
            anyhow::ensure!(
                d.accepted == d.expected,
                "incomplete playback at {}: accepted {} of {}",
                d.port,
                d.accepted,
                d.expected
            );
        }
        Ok(())
    }
}

impl CaptureBinding for &mut DeliveryReport {
    const EXTERNAL_CUTOFF: bool = true;
    fn guard(&self) -> Option<Tag> {
        self.cutoff
    }
    const ENABLED: bool = true;

    fn accepted<'a>(
        &mut self,
        event: Accepted,
        _: impl FnOnce(PortIndex) -> Result<&'a dyn Any, ExecutionError>,
    ) -> Result<(), ExecutionError> {
        match event {
            Accepted::Port(port, _) => self.count(port),
            Accepted::End(_, boundary) => self.boundary = boundary,
            _ => {}
        }
        Ok(())
    }
}
