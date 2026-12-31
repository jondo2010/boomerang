//! Find the earliest logical mismatch independently of dispatch order.
use super::*;
use std::fmt::Debug;

/// Exact comparison of independent logical streams from two executions.
pub struct Comparison<'a> {
    /// Original evidence.
    expected: &'a Recording,
    /// Recomputed evidence.
    actual: &'a Recording,
    /// Earliest mismatch, with a stable endpoint tie-break.
    first: Option<(Tag, String, String)>,
}

impl Recording {
    /// Compare selected streams independently of physical callback order.
    pub fn compare<'a>(&'a self, actual: &'a Self) -> Comparison<'a> {
        Comparison {
            expected: self,
            actual,
            first: None,
        }
    }
}

impl Comparison<'_> {
    /// Keep the earliest logical difference across all selected streams.
    fn difference(&mut self, tag: Tag, name: String, detail: String) {
        let next = (tag, name, detail);
        if self.first.as_ref().is_none_or(|first| next < *first) {
            self.first = Some(next);
        }
    }

    /// Compare presence, full tags, occurrence order and typed values.
    pub fn stream<T: PartialEq + Debug + 'static>(mut self, stream: &Stream<T>) -> Result<Self> {
        let horizon = self.expected.complete_boundary()?.min(
            self.actual
                .end
                .context("candidate recording is incomplete")?
                .1,
        );
        let expected = self.expected.events(stream)?;
        let actual = self.actual.events(stream)?;
        for i in 0..expected.len().max(actual.len()) {
            let (left, right) = (expected.get(i), actual.get(i));
            if left == right {
                continue;
            }
            let tag = left.into_iter().chain(right).map(|e| e.tag).min().unwrap();
            if tag > horizon {
                break;
            }
            let describe = |event: Option<&RecordedEvent<T>>| match event.filter(|e| e.tag == tag) {
                Some(event) => format!("{:?}", event.value),
                None => "absent".into(),
            };
            let name = stream.point.to_string();
            self.difference(
                tag,
                name,
                format!(
                    "occurrence {} expected {}, actual {}",
                    i + 1,
                    describe(left),
                    describe(right)
                ),
            );
            break;
        }
        Ok(self)
    }

    /// Compare accepted stop requests separately from the effective shutdown boundary.
    pub fn termination(mut self) -> Self {
        let (expected, actual) = (&self.expected.requests, &self.actual.requests);
        for i in 0..expected.len().max(actual.len()) {
            let (left, right) = (expected.get(i), actual.get(i));
            if left != right {
                let tag = left.into_iter().chain(right).map(|e| e.0).min().unwrap();
                self.difference(
                    tag,
                    "stop request".into(),
                    format!("expected {left:?}, actual {right:?}"),
                );
                break;
            }
        }
        if let (Some(left), Some(right)) = (self.expected.end, self.actual.end) {
            if left != right {
                self.difference(
                    left.1.min(right.1),
                    "shutdown".into(),
                    format!(
                        "expected {:?} at {}, actual {:?} at {}{}",
                        left.0,
                        left.1,
                        right.0,
                        right.1,
                        if right.2 {
                            " (verification limit reached)"
                        } else {
                            ""
                        }
                    ),
                );
            }
        }
        self
    }

    /// Report the first logical divergence or an evidence error.
    pub fn verify(self) -> Result<()> {
        let required = self.expected.complete_boundary()?;
        let (_, limit, guarded) = self
            .actual
            .end
            .context("candidate recording is incomplete")?;
        if let Some((tag, name, detail)) = self.first {
            anyhow::bail!("replay divergence at {tag} on {name}: {detail}");
        }
        ensure!(
            limit >= required,
            "incomplete candidate evidence through {limit}, expected through {required}"
        );
        ensure!(
            !guarded,
            "replay divergence at {limit}: verification limit reached without application shutdown"
        );
        self.actual.complete_boundary()?;
        Ok(())
    }
}
