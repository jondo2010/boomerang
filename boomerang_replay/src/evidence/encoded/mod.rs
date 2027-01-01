//! Logical comparison without application payload types.
use super::*;
use std::fmt;

#[cfg(test)]
mod tests;

/// An occurrence retained for diagnostics.
#[derive(PartialEq)]
struct Occurrence {
    /// Full logical tag.
    tag: Tag,
    /// Position within this tag.
    ordinal: u64,
    /// Uninterpreted wire value.
    payload: Vec<u8>,
}

/// Evidence collected before completion.
struct Selection {
    /// Effective configuration schema.
    schema: Representation,
    /// Opaque scenario settings.
    configuration: Vec<u8>,
    /// Stable identities in manifest order.
    channels: Vec<Channel>,
    /// Only diagnostic streams retain their payloads.
    histories: TinyMap<StreamIndex, Option<Vec<Occurrence>>>,
}

/// Validate an encoded recording in one pass.
pub struct Scan {
    /// Shared ordering and integrity checks.
    validation: Validation,
    /// Selected evidence for this pass.
    selection: Selection,
}

impl Scan {
    /// Retain occurrences only at the given zero-based manifest positions.
    pub fn new(manifest: &Manifest, retain: &[usize]) -> Result<Self> {
        let validation = Validation::new(manifest)?;
        let mut histories = TinyMap::new();
        for _ in &manifest.streams {
            histories.insert(None);
        }
        for &position in retain {
            ensure!(
                position < manifest.streams.len(),
                "invalid retained stream position {position}"
            );
            histories[StreamIndex::new(position.try_into()?)] = Some(Vec::new());
        }
        Ok(Self {
            validation,
            selection: Selection {
                schema: manifest.schema.clone(),
                configuration: manifest.configuration.clone(),
                channels: manifest.streams.clone(),
                histories,
            },
        })
    }

    /// Validate every event, including those outside the diagnostic selection.
    pub fn push(&mut self, event: Event<'_>) -> Result<()> {
        let index = self.validation.accept(event)?;
        if let Some(history) = &mut self.selection.histories[index] {
            history.push(Occurrence {
                tag: event.tag,
                ordinal: event.ordinal,
                payload: event.payload.to_vec(),
            });
        }
        Ok(())
    }

    /// Release evidence only after all summaries and termination checks succeed.
    pub fn finish(self, completion: Completion) -> Result<Encoded> {
        self.finish_evidence(FinalEvidence::Execution(completion), None)
    }

    /// Validate either kind of evidence, including restrictions on parent identity.
    pub fn finish_evidence(
        self,
        completion: FinalEvidence,
        parent: Option<[u8; 32]>,
    ) -> Result<Encoded> {
        self.finish_with_dependencies(completion, parent, None)
    }

    /// Validate the reference graph without adding it to logical comparison.
    pub fn finish_with_dependencies(
        self,
        completion: FinalEvidence,
        parent: Option<[u8; 32]>,
        dependencies: Option<DependencyEvidence>,
    ) -> Result<Encoded> {
        let (history, summaries) = self.validation.finish_evidence(
            completion,
            parent,
            Recording::default(),
            dependencies,
        )?;
        Ok(Encoded {
            storage_stop: None,
            selection: self.selection,
            summaries,
            requests: history.requests,
            end: history.end.context("missing final evidence")?,
        })
    }
}

/// Complete logical evidence from one validated pass.
pub struct Encoded {
    /// Authenticated by the storage adapter against the execution evidence.
    pub storage_stop: Option<crate::streaming::StoragePressure>,
    /// Configuration, channel identities and optional histories.
    selection: Selection,
    /// Counts and digests checked against the recomputed values.
    summaries: Vec<Summary>,
    /// Graceful requests in acceptance order.
    requests: Vec<(Tag, StopRequest)>,
    /// Validated execution termination or scenario horizon.
    end: End,
}

impl Encoded {
    /// Check compatibility and return manifest positions requiring diagnostic histories.
    pub fn differing(&self, actual: &Self) -> Result<Vec<usize>> {
        ensure!(
            std::mem::discriminant(&self.end) == std::mem::discriminant(&actual.end),
            "incompatible scenario and execution evidence"
        );
        let (left, right) = (&self.selection, &actual.selection);
        ensure!(
            left.schema == right.schema,
            "incompatible configuration schema"
        );
        ensure!(
            left.configuration == right.configuration,
            "incompatible configuration bytes"
        );
        ensure!(
            left.channels.len() == right.channels.len(),
            "incompatible observation count"
        );
        for (a, b) in left.channels.iter().zip(&right.channels) {
            if a != b {
                ensure!(
                    a.path == b.path && a.delivery == b.delivery,
                    "incompatible observation: expected {}, actual {}",
                    a.point()?,
                    b.point()?
                );
                let field = if a.contract != b.contract {
                    "contract"
                } else if a.version != b.version {
                    "contract version"
                } else if a.key != b.key {
                    "semantic key"
                } else {
                    "schema"
                };
                anyhow::bail!("incompatible {field} at {}", a.point()?);
            }
        }
        Ok(self
            .summaries
            .iter()
            .zip(&actual.summaries)
            .enumerate()
            .filter_map(|(i, (a, b))| (a.count != b.count || a.digest != b.digest).then_some(i))
            .collect())
    }

    /// Compare through the earlier boundary. Both sides must retain every differing stream.
    pub fn compare(&self, actual: &Self) -> Result<ComparisonOutcome> {
        let positions = self.differing(actual)?;
        let mut first = self.completion_difference(actual);
        for position in positions {
            let index = StreamIndex::new(position.try_into()?);
            let expected = self.selection.histories[index]
                .as_deref()
                .context("missing expected diagnostic history")?;
            let observed = actual.selection.histories[index]
                .as_deref()
                .context("missing actual diagnostic history")?;
            let (a, b) = mismatch(expected, observed)
                .context("inconsistent stream digest and diagnostic history")?;
            let tag = a
                .into_iter()
                .chain(b)
                .map(|e| e.tag)
                .min()
                .context("missing diagnostic event")?;
            if tag > self.end.boundary().min(actual.end.boundary()) {
                continue;
            }
            let channel = &self.selection.channels[position];
            let diff = Difference {
                tag,
                name: channel.point()?.to_string(),
                observation: label(channel),
                detail: occurrence_detail(a.filter(|e| e.tag == tag), b.filter(|e| e.tag == tag)),
            };
            first = first.into_iter().chain([diff]).min();
        }
        if let Some(diff) = first {
            return Ok(ComparisonOutcome::Diverged(diff));
        }
        let observations = self
            .selection
            .channels
            .iter()
            .zip(&self.summaries)
            .map(|(channel, summary)| (label(channel), summary.count))
            .collect();
        Ok(ComparisonOutcome::Equivalent(ComparisonSummary {
            observations,
            end: self.end,
        }))
    }

    /// Compare compatible scenarios by horizon and executions by requests and termination.
    fn completion_difference(&self, actual: &Self) -> Option<Difference> {
        let (expected, left, observed, right) = match (self.end, actual.end) {
            (End::Scenario(left), End::Scenario(right)) => {
                return (left != right).then(|| Difference {
                    tag: left.min(right),
                    name: "scenario horizon".into(),
                    observation: "scenario horizon".into(),
                    detail: format!("expected {left}, actual {right}"),
                })
            }
            (End::Execution(expected, left, _), End::Execution(observed, right, _)) => {
                (expected, left, observed, right)
            }
            _ => unreachable!("checked compatible evidence kinds"),
        };
        let request = mismatch(&self.requests, &actual.requests).map(|(a, b)| {
            let describe = |request: Option<&(Tag, StopRequest)>| match request {
                Some((tag, stop)) => format!("{stop:?} at {tag}"),
                None => "absent".into(),
            };
            Difference {
                tag: a
                    .into_iter()
                    .chain(b)
                    .map(|r| r.0)
                    .min()
                    .expect("at least one request"),
                name: "stop request".into(),
                observation: "stop request".into(),
                detail: format!("expected {}, actual {}", describe(a), describe(b)),
            }
        });
        let shutdown =
            (expected != observed || left != right || self.storage_stop != actual.storage_stop)
                .then(|| Difference {
                    tag: left.min(right),
                    name: "shutdown".into(),
                    observation: "shutdown".into(),
                    detail: format!(
                    "expected {expected:?} at {left} ({:?}), actual {observed:?} at {right} ({:?})",
                    self.storage_stop, actual.storage_stop
                ),
                });
        request.into_iter().chain(shutdown).min()
    }
}

/// Find the first unequal pair or the first element of an unmatched suffix.
fn mismatch<'a, T: PartialEq>(a: &'a [T], b: &'a [T]) -> Option<(Option<&'a T>, Option<&'a T>)> {
    let i = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    (i < a.len().max(b.len())).then(|| (a.get(i), b.get(i)))
}

/// Describe presence or the first unequal payload byte at the earliest tag.
fn occurrence_detail(a: Option<&Occurrence>, b: Option<&Occurrence>) -> String {
    let byte = |value: Option<&u8>| {
        value.map_or_else(|| "end of payload".into(), |v| format!("0x{v:02x}"))
    };
    match (a, b) {
        (Some(a), Some(b)) => {
            let offset = a
                .payload
                .iter()
                .zip(&b.payload)
                .take_while(|(x, y)| x == y)
                .count();
            format!(
                "Occurrence {}, payload byte {offset}, expected {}, actual {}",
                a.ordinal,
                byte(a.payload.get(offset)),
                byte(b.payload.get(offset))
            )
        }
        (Some(a), None) => format!("Occurrence {}, expected present, actual absent", a.ordinal),
        (None, Some(b)) => format!("Occurrence {}, expected absent, actual present", b.ordinal),
        _ => unreachable!("at least one occurrence at the earliest tag"),
    }
}

/// Render the observation role before its canonical path.
fn label(channel: &Channel) -> String {
    let role = if channel.delivery {
        "delivery"
    } else {
        "publication"
    };
    format!("{role} {}", channel.path)
}

/// Result of comparing two compatible recordings.
pub enum ComparisonOutcome {
    /// All occurrences and completion evidence agree.
    Equivalent(ComparisonSummary),
    /// Earliest observable difference.
    Diverged(Difference),
}

/// Counts and completion shared by equivalent recordings.
pub struct ComparisonSummary {
    /// All selected observations, including silence.
    observations: Vec<(String, u64)>,
    /// Matching execution termination or scenario horizon.
    end: End,
}

impl fmt::Display for ComparisonSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (name, count) in &self.observations {
            writeln!(f, "{name}: {count}")?;
        }
        match self.end {
            End::Execution(terminal, boundary, _) => {
                write!(f, "Matching termination: {terminal:?} at {boundary}")
            }
            End::Scenario(horizon) => write!(f, "Matching scenario horizon: {horizon}"),
        }
    }
}

/// First difference ordered by full tag and the typed comparison's stable name.
#[derive(Eq, Ord, PartialEq, PartialOrd)]
pub struct Difference {
    /// First divergent logical instant.
    tag: Tag,
    /// Tie-break key from typed comparison.
    name: String,
    /// Display label for this observation or lifecycle event.
    observation: String,
    /// Expected and actual evidence.
    detail: String,
}

impl fmt::Display for Difference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Divergence at ({} ns, {}) on {}\n{}",
            self.tag.offset().as_nanos(),
            self.tag.microstep(),
            self.observation,
            self.detail
        )
    }
}
