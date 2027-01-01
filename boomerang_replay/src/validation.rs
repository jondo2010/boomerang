//! Compile stream-local occurrence cursors and check scheduler acceptance.
use super::*;
use boomerang_runtime_types::image::PortIndex;

/// Scheduler action at a validation boundary.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Decision {
    /// Continue dispatch.
    Continue,
    /// Prevent new dispatch and drain outstanding work.
    Stop,
}

/// Typed equality for an explicit observation.
type Equal = fn(&dyn Any, &dyn Any) -> Result<bool>;

/// Selections that borrow the recording only until image binding.
pub struct Checks<'a> {
    /// Sealed reference history.
    reference: &'a Recording,
    /// Bounded publication inputs and the accepted application stop ledger.
    indexed: BTreeMap<ObservationPoint, Box<dyn HostedPlayback>>,
    /// Require exact termination for a complete indexed run.
    strict_end: bool,
    /// Per-observation application equality.
    explicit: BTreeMap<ObservationPoint, Equal>,
}

impl<'a> Checks<'a> {
    /// Start with no additional comparisons.
    pub fn new(reference: &'a Recording) -> Self {
        Self {
            reference,
            indexed: Default::default(),
            strict_end: false,
            explicit: BTreeMap::new(),
        }
    }
    /// Select an indexed publication. Compare its canonical representation.
    pub fn publication(
        &mut self,
        point: ObservationPoint,
        cursor: Box<dyn HostedPlayback>,
    ) -> Result<()> {
        ensure!(
            self.indexed.insert(point, cursor).is_none(),
            "duplicate publication"
        );
        Ok(())
    }
    /// Require the exact stop ledger and cutoff from an execution.
    pub fn verify_termination(&mut self, external: bool) -> Result<()> {
        if !external {
            self.reference.requested_boundary()?;
        }
        self.strict_end = true;
        Ok(())
    }
    /// Return all reader controls before the monitor takes ownership.
    pub fn workers(&self) -> impl Iterator<Item = Arc<dyn Prefetch>> + '_ {
        self.indexed.values().filter_map(|p| p.prefetch())
    }
    /// Require typed comparison of this observation, even under open-loop playback.
    pub fn compare<T: PartialEq + 'static>(&mut self, stream: &Stream<T>) -> Result<()> {
        self.reference
            .events(stream)
            .with_context(|| format!("missing comparison evidence at {}", stream.point))?;
        self.explicit.insert(stream.point.clone(), |left, right| {
            Ok(left
                .downcast_ref::<T>()
                .context("wrong reference payload")?
                == right
                    .downcast_ref::<T>()
                    .context("wrong candidate payload")?)
        });
        Ok(())
    }
    /// Resolve the selected streams against compiled slots. Keep immediate paths under every policy.
    /// Pass all selected delivery identities, including inputs without feedback paths.
    pub fn bind<'d>(
        mut self,
        owner: &Streams,
        ports: &BTreeMap<PortId, PortIndex>,
        deliveries: impl IntoIterator<Item = &'d PortId>,
        paths: &[DependencyPath],
        policy: FeedbackPolicy,
        on_difference: OnDifference,
    ) -> Result<Validation> {
        let reference = self.reference;
        ensure!(
            Arc::ptr_eq(&owner.0, &reference.owner),
            "foreign replay reference"
        );
        let report = ReplayReport {
            owner: owner.0.clone(),
            policy,
            horizon: reference.complete_boundary()?,
            inclusive: reference.scenario_horizon().is_none(),
            last_completed: None,
            before: None,
            stop: None,
            feedback_stop: false,
            comparison_stop: false,
            matched: self.indexed.keys().cloned().map(|p| (p, 0)).collect(),
            differences: BTreeMap::new(),
            feedback_differences: BTreeMap::new(),
            deliveries: deliveries.into_iter().cloned().collect(),
            invalidations: BTreeMap::new(),
        };
        let mut selected: BTreeMap<_, Vec<_>> = self
            .explicit
            .keys()
            .chain(self.indexed.keys())
            .cloned()
            .map(|p| (p, vec![]))
            .collect();
        for path in paths {
            ensure!(
                report.deliveries.contains(&path.target),
                "unselected feedback delivery {}",
                path.target
            );
            let point = ObservationPoint::Publication(path.source.clone());
            if policy != FeedbackPolicy::OpenLoop || selected.contains_key(&point) {
                selected.entry(point).or_default().push(path.clone());
            }
        }
        let mut cursors = Vec::new();
        for (point, paths) in selected {
            let i = *reference
                .index
                .get(&point)
                .with_context(|| match paths.first() {
                    Some(path) => format!(
                        "{policy:?} missing feedback publication {point} for {}",
                        path.target
                    ),
                    None => format!("missing comparison evidence at {point}"),
                })?;
            let port = *ports
                .get(point.port())
                .with_context(|| format!("missing validation endpoint {point}"))?;
            let indexed = self.indexed.remove(&point);
            ensure!(
                !self.strict_end || indexed.is_some(),
                "missing indexed publication {point}"
            );
            let history = reference.streams[i].1.share();
            let explicit = self.explicit.get(&point).copied();
            let feedback = policy != FeedbackPolicy::OpenLoop && !paths.is_empty();
            #[cfg(feature = "persistence")]
            let codec = reference
                .bindings
                .as_ref()
                .and_then(|b| b.get(i))
                .filter(|_| feedback || indexed.is_some())
                .map(|b| b.codec);
            #[cfg(feature = "persistence")]
            let canonical = codec.is_some();
            #[cfg(not(feature = "persistence"))]
            let canonical = false;
            if let Some(path) = paths.first() {
                ensure!(
                    !feedback || canonical || explicit.is_some(),
                    "{policy:?} needs persistent or explicitly typed feedback evidence at {point} for {}",
                    path.target
                );
            }
            #[cfg(feature = "hosted-tracing")]
            tracing::debug!(target: "boomerang::replay", stream = %point, feedback,
                typed = explicit.is_some(), canonical, silent = history.last_tag().is_none(),
                "Check each occurrence against the complete history. Silence requires absence");
            cursors.push(Cursor {
                point,
                port,
                history,
                indexed,
                explicit,
                paths,
                feedback,
                next: 0,
                #[cfg(feature = "persistence")]
                codec,
            });
        }
        Ok(Validation {
            requests: self
                .strict_end
                .then(|| reference.requests.iter().copied().collect()),
            cursors,
            report,
            on_difference,
        })
    }
}

/// Independent stream progress. A comparator retires after its first difference.
struct Cursor {
    /// Stable endpoint.
    point: ObservationPoint,
    /// Compiled storage slot, possibly shared with other observations.
    port: PortIndex,
    /// An indexed cursor supersedes the empty typed history.
    indexed: Option<Box<dyn HostedPlayback>>,
    /// Shared reference occurrences.
    history: Box<dyn History>,
    /// Next zero-based occurrence.
    next: usize,
    /// Active typed comparison.
    explicit: Option<Equal>,
    /// Returning deliveries and ordered path delays.
    paths: Vec<DependencyPath>,
    /// Active feedback check.
    feedback: bool,
    /// Exact wire equality for automatically selected feedback.
    #[cfg(feature = "persistence")]
    codec: Option<PayloadCodec>,
}

impl Cursor {
    /// A retired stream has no more absence obligations.
    fn expected(&self) -> Option<Tag> {
        if let Some(cursor) = &self.indexed {
            cursor.next_tag()
        } else if self.feedback || self.explicit.is_some() {
            self.history.occurrence(self.next).map(|e| e.0)
        } else {
            None
        }
    }

    /// Compare presence first. Explicit equality and canonical payload equality can disagree.
    fn check(
        &mut self,
        report: &mut ReplayReport,
        on_difference: OnDifference,
        tag: Tag,
        actual: Option<&dyn Any>,
        encoded: &mut Option<Arc<[u8]>>,
    ) -> Result<()> {
        #[cfg(feature = "persistence")]
        if let Some(cursor) = &mut self.indexed {
            let expected = if cursor.next_tag() == Some(tag) {
                Some(
                    cursor
                        .take_boxed(tag)
                        .context("indexed reference underrun")?,
                )
            } else {
                None
            };
            let codec = self.codec.context("missing publication codec")?;
            let left = expected.as_deref().map(|v| (codec.encode)(v)).transpose()?;
            let right = actual.map(codec.encode).transpose()?;
            self.next += 1;
            if left == right {
                *report.matched.get_mut(&self.point).unwrap() += 1;
                return Ok(());
            }
            let difference = Difference {
                stream: self.point.clone(),
                tag,
                occurrence: self.next,
                detail: Some(Difference::payload_detail(
                    left.as_deref(),
                    right.as_deref(),
                )),
                expected: expected.map(Arc::from),
                actual: right
                    .as_deref()
                    .map(codec.transfer)
                    .transpose()?
                    .map(Arc::from),
            };
            if self.feedback {
                report.feedback_stop = true;
                report
                    .feedback_differences
                    .insert(self.point.clone(), difference);
            } else {
                report.comparison_stop = true;
                report.differences.insert(self.point.clone(), difference);
            }
            return Ok(());
        }
        let expected = self
            .history
            .occurrence(self.next)
            .filter(|e| e.0 == tag)
            .map(|e| e.1);
        let pair = expected.zip(actual);
        let typed_match = match (self.explicit, pair) {
            (Some(eq), Some((left, right))) => eq(left, right)?,
            _ => false,
        };
        let comparison = self.explicit.is_some() && !typed_match;
        #[cfg(feature = "persistence")]
        let feedback_match =
            if let (true, Some(codec), Some((left, right))) = (self.feedback, self.codec, pair) {
                let bytes = match encoded {
                    Some(bytes) => bytes,
                    None => encoded.insert((codec.encode)(right)?.into()),
                };
                (codec.encode)(left)?.as_slice() == bytes.as_ref()
            } else {
                typed_match
            };
        #[cfg(not(feature = "persistence"))]
        let feedback_match = {
            let _ = encoded;
            typed_match
        };
        let divergence = self.feedback && !feedback_match;
        self.next += 1;
        #[cfg(feature = "hosted-tracing")]
        tracing::trace!(target: "boomerang::replay", stream = %self.point, %tag, occurrence = self.next,
            expected = expected.is_some(), actual = actual.is_some(),
            typed_match = ?self.explicit.map(|_| typed_match), feedback_match = ?self.feedback.then_some(feedback_match),
            "Check occurrence");
        if !comparison && !divergence {
            return Ok(());
        }
        let difference = Difference {
            stream: self.point.clone(),
            tag,
            occurrence: self.next,
            detail: None,
            expected: expected.map(|v| self.history.snapshot(v)).transpose()?,
            actual: actual.map(|v| self.history.snapshot(v)).transpose()?,
        };
        if comparison {
            report
                .differences
                .insert(self.point.clone(), difference.clone());
            report.comparison_stop |= on_difference == OnDifference::Stop;
            self.explicit = None;
        }
        report.feedback_stop |= divergence && report.policy == FeedbackPolicy::Strict;
        #[cfg(feature = "hosted-tracing")]
        tracing::debug!(target: "boomerang::replay", stream = %self.point, %tag, occurrence = self.next,
            cause = match (expected, actual) {
                (None, _) => "unexpected occurrence",
                (_, None) => "absent occurrence",
                _ => "changed value",
            }, comparison, divergence,
            feedback_stop = report.feedback_stop, comparison_stop = report.comparison_stop,
            "First difference for the active check");
        if divergence {
            report
                .feedback_differences
                .insert(self.point.clone(), difference.clone());
            self.feedback = false;
            for path in &self.paths {
                let from = path.minimum_arrival(tag)?;
                #[cfg(feature = "hosted-tracing")]
                tracing::debug!(target: "boomerang::replay", delivery = %path.target, %from,
                    cause = %self.point, %tag, occurrence = self.next,
                    "Earliest possible influence of this divergence on the recorded delivery");
                let old = report.invalidations.get(&path.target);
                if old.is_none_or(|i| {
                    (from, tag, &self.point) < (i.from, i.cause.tag, &i.cause.stream)
                }) {
                    report.invalidations.insert(
                        path.target.clone(),
                        Invalidation {
                            from,
                            cause: difference.clone(),
                        },
                    );
                }
            }
        }
        Ok(())
    }
}

/// Owned online verification state for a single compiled execution.
pub struct Validation {
    /// Pending requests in acceptance order, independent of the effective boundary.
    requests: Option<std::collections::VecDeque<(Tag, StopRequest)>>,
    /// Independent histories in stable endpoint order.
    cursors: Vec<Cursor>,
    /// Authoritative evidence, including interrupted execution.
    report: ReplayReport,
    /// Explicit comparison stop selection.
    on_difference: OnDifference,
}

impl Validation {
    /// A validated indexed execution fixes its effective shutdown tag.
    pub fn cutoff(&self) -> Option<Tag> {
        self.requests.as_ref().map(|_| self.report.horizon)
    }
    /// Compare application intent independently from shutdown.
    pub fn accepted_stop(&mut self, tag: Tag, request: StopRequest) -> Result<()> {
        if let Some(requests) = &mut self.requests {
            let expected = requests.pop_front();
            ensure!(
                expected == Some((tag, request)),
                "stop request at {tag}: expected {expected:?}, actual {request:?}"
            );
        }
        Ok(())
    }
    /// Require every published value and stop request through the terminal boundary.
    pub fn check_end(&self, tag: Tag) -> Result<()> {
        if let Some(requests) = &self.requests {
            ensure!(
                requests.is_empty(),
                "missing stop request {:?}",
                requests.front()
            );
            ensure!(
                tag == self.report.horizon,
                "expected shutdown at {}, actual {tag}",
                self.report.horizon
            );
            for c in &self.cursors {
                ensure!(c.expected().is_none(), "unconsumed publication {}", c.point);
            }
        }
        Ok(())
    }
    /// Inspect partial evidence without consuming the validation state.
    pub fn report(&self) -> &ReplayReport {
        &self.report
    }
    /// Release histories and retain only diagnostic snapshots.
    pub fn finish(mut self, reason: ReplayStop) -> ReplayReport {
        self.report.stop = Some(reason);
        #[cfg(feature = "hosted-tracing")]
        if tracing::enabled!(target: "boomerang::replay", tracing::Level::DEBUG) {
            let report = &self.report;
            for delivery in &report.deliveries {
                let from = report.invalidations.get(delivery).map(|i| i.from);
                tracing::debug!(target: "boomerang::replay", %delivery, unverified_from = ?from,
                "{}", match report.policy {
                    FeedbackPolicy::OpenLoop => "Feedback unchecked",
                    _ if from.is_some() => "Feedback verified only before the first possible influence within completed coverage",
                    _ => "Feedback verified within completed coverage",
                });
            }
            tracing::debug!(target: "boomerang::replay", stop = ?reason,
            feedback_stop = report.feedback_stop, comparison_stop = report.comparison_stop,
            last_completed = ?report.last_completed, silence_checked_before = ?report.before,
            "{}", match reason {
                ReplayStop::Shutdown => "Application shutdown completed",
                ReplayStop::Horizon => "Reference coverage ended without application shutdown",
                ReplayStop::Limit => "Explicit timeout ended verification",
                ReplayStop::Verification => "Verification stopped dispatch. Interrupted work does not extend coverage",
                ReplayStop::Failure => "Execution failed. Preserve only the verified prefix",
                ReplayStop::Incomplete => "Execution ended without complete coverage",
            });
        }
        self.report
    }
    /// A stop is sticky. Later results from outstanding callbacks cannot extend the prefix.
    fn decision(&self) -> Decision {
        if self.report.feedback_stop || self.report.comparison_stop {
            Decision::Stop
        } else {
            Decision::Continue
        }
    }
    /// Check one accepted value independently of output capture.
    pub fn accept(&mut self, port: PortIndex, tag: Tag, value: &dyn Any) -> Result<Decision> {
        self.accept_and_capture(port, tag, value, None)
    }
    /// Snapshot the same accepted value when recording is active. Share its canonical bytes with export.
    pub fn accept_and_capture(
        &mut self,
        port: PortIndex,
        tag: Tag,
        value: &dyn Any,
        recorder: Option<&mut Recorder>,
    ) -> Result<Decision> {
        if self.decision() == Decision::Stop {
            return Ok(Decision::Stop);
        }
        let mut encoded = None;
        for cursor in &mut self.cursors {
            if cursor.port == port
                && (cursor.indexed.is_some() || cursor.feedback || cursor.explicit.is_some())
            {
                ensure!(
                    cursor.expected().is_none_or(|t| t >= tag),
                    "unchecked advancement to {tag}"
                );
                cursor.check(
                    &mut self.report,
                    self.on_difference,
                    tag,
                    Some(value),
                    &mut encoded,
                )?;
            }
        }
        if let Some(recorder) = recorder {
            recorder.capture_port(port, tag, value)?;
            #[cfg(feature = "persistence")]
            if let Some(bytes) = encoded {
                recorder.retain_payload(port, bytes);
            }
        }
        Ok(self.decision())
    }

    /// Establish absence only where the scheduler proves no more occurrences are possible.
    /// Return the last tag checked, including the tag that caused a stop.
    fn absence(&mut self, eligible: impl Fn(&Cursor, Tag) -> bool) -> Result<Option<Tag>> {
        if self.decision() == Decision::Stop {
            return Ok(None);
        }
        let mut pending: Vec<_> = self
            .cursors
            .iter()
            .enumerate()
            .filter_map(|(i, c)| c.expected().filter(|&t| eligible(c, t)).map(|t| (t, i)))
            .collect();
        pending.sort_unstable();
        // The same absence check can prove several independent differences at one tag.
        let mut previous = None;
        for (tag, i) in pending {
            if previous != Some(tag) && self.decision() == Decision::Stop {
                break;
            }
            self.cursors[i].check(&mut self.report, self.on_difference, tag, None, &mut None)?;
            previous = Some(tag);
        }
        Ok(previous)
    }
    /// Check only immediate upstream publications before this provider releases its delivery.
    pub fn complete_producers(&mut self, delivery: &PortId, tag: Tag) -> Result<Decision> {
        self.absence(|c, t| {
            t == tag
                && c.paths
                    .iter()
                    .any(|p| &p.target == delivery && p.delays.is_empty())
        })?;
        Ok(self.decision())
    }
    /// Check silence through a fully drained tag. Do not call for interrupted work.
    pub fn complete_tag(&mut self, tag: Tag) -> Result<Decision> {
        if self.decision() == Decision::Stop {
            return Ok(Decision::Stop);
        }
        #[cfg(feature = "hosted-tracing")]
        tracing::trace!(target: "boomerang::replay", %tag, "All work drained. Check for absent occurrences through this tag");
        self.absence(|_, t| t <= tag)?;
        self.report.last_completed = Some(tag);
        Ok(self.decision())
    }
    /// Check the silent interval strictly before the proposed next tag, including skipped microsteps.
    pub fn before_advance(&mut self, next: Tag) -> Result<Decision> {
        #[cfg(feature = "hosted-tracing")]
        tracing::trace!(target: "boomerang::replay", %next, "Check for absent occurrences strictly before the proposed tag");
        let checked = self.absence(|_, t| t < next)?;
        let result = self.decision();
        #[cfg(feature = "hosted-tracing")]
        tracing::trace!(target: "boomerang::replay", %next, ?result, "Advancement decision");
        if result == Decision::Continue {
            self.report.before = Some(next);
        } else if let Some(stop) = checked {
            self.report.before = Some(stop);
        }
        Ok(result)
    }
}
