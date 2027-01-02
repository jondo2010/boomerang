//! Construct typed delivery histories without a deployment.
use super::*;

/// A persistent selection of input deliveries under construction.
pub struct Scenario {
    /// Typed histories without execution evidence.
    recording: Recording,
    /// A rejected delivery prevents publication of partial input.
    failed: bool,
}

impl PersistentCapture {
    /// Validate the selection against declared delivery points before authoring.
    pub fn scenario(self, app: &impl Declarations) -> Result<Scenario> {
        let resolved = self
            .finish()
            .resolve(app.declarations().0, None, |point, _| {
                ensure!(
                    matches!(point, ObservationPoint::Delivery(_)),
                    "scenario requires a delivery at {point}"
                );
                Ok(())
            })?;
        Ok(Scenario {
            recording: resolved.recording,
            failed: false,
        })
    }
}

impl Scenario {
    /// Append one delivery. Tags must increase strictly within each input.
    /// Any failure invalidates the entire scenario.
    pub fn deliver<T: PersistentPayload + Clone + Send + Sync + 'static>(
        &mut self,
        stream: &Stream<T>,
        tag: Tag,
        value: T,
    ) -> Result<()> {
        ensure!(!self.failed, "scenario has a failed delivery");
        self.failed = true;
        ensure!(
            Arc::ptr_eq(&self.recording.owner, &stream.owner),
            "foreign scenario stream"
        );
        let point = &stream.point;
        let &index = self
            .recording
            .index
            .get(point)
            .with_context(|| format!("unselected scenario input at {point}"))?;
        let selected = self
            .recording
            .bindings
            .as_ref()
            .and_then(|bindings| bindings.get(index));
        ensure!(
            selected
                .zip(stream.binding)
                .is_some_and(|(a, b)| a.key == b.key
                    && a.contract == b.contract
                    && a.codec.ty == b.codec.ty),
            "missing or incompatible persistent binding at {point}"
        );
        let history = &mut self.recording.streams[index].1;
        ensure!(
            history.last_tag().is_none_or(|previous| previous < tag),
            "scenario tags must increase at {point} ({tag})"
        );
        history.push(tag, &value)?;
        self.failed = false;
        Ok(())
    }

    /// Seal every selected input, including silent inputs, up to the exclusive horizon.
    pub fn finish(mut self, horizon: Tag) -> Result<Recording> {
        ensure!(!self.failed, "scenario has a failed delivery");
        for (point, &index) in &self.recording.index {
            ensure!(
                self.recording.streams[index]
                    .1
                    .last_tag()
                    .is_none_or(|tag| tag < horizon),
                "delivery at {point} must precede scenario horizon {horizon}"
            );
        }
        self.recording.end = Some(End::Scenario(horizon));
        Ok(self.recording)
    }
}
