//! Selective next-event reporting for one central RTI participant.
//!
//! The participant serializes these operations with outbound payload submission.
//! Only the scheduler can supply an accepted grant. Receiving a grant on the wire
//! does not establish that its revision is current.

use crate::WireTag;

/// One local next-event publication. Replies apply only to the revision that produced them.
/// The participant must admit preceding payloads before it applies a matching grant.
#[derive(Clone, Copy, Debug)]
pub struct Publication {
    /// Participant-owned revision of this next-event candidate.
    revision: u64,
    /// Earliest work, or no current work for an idle publication.
    next_event: Option<WireTag>,
}

impl Publication {
    /// Record the candidate selected by the participant for this revision.
    pub const fn new(revision: u64, next_event: Option<WireTag>) -> Self {
        Self {
            revision,
            next_event,
        }
    }

    /// Construct the ordered NET request without choosing a transport storage type.
    pub fn request<R, P, D>(self) -> crate::wire::Request<R, P, D> {
        crate::wire::Request::Publish {
            revision: self.revision,
            next_event: self.next_event,
        }
    }

    /// Check freshness and coverage before accepting authority for a finite candidate.
    pub fn accepts_grant(self, revision: u64, horizon: WireTag) -> bool {
        revision == self.revision
            && self
                .next_event
                .is_some_and(|tag| tag.is_finite() && tag <= horizon)
    }

    /// Check that terminal idle authority corresponds to this idle publication.
    pub fn accepts_idle(self, revision: u64) -> bool {
        revision == self.revision && self.next_event.is_none()
    }
}

/// Constant-space state for one participant in one membership epoch.
#[derive(Debug)]
pub struct ReportState {
    /// Downstream next event tag, tightened by outbound payloads.
    dnet: WireTag,
    /// Latest suppressed next event tag and its original publication revision.
    skipped: Option<(u64, WireTag)>,
}

impl Default for ReportState {
    fn default() -> Self {
        Self {
            dnet: WireTag::NEVER,
            skipped: None,
        }
    }
}

impl ReportState {
    /// Sends the next event tag (NET) unless both downstream advice and accepted authority cover it.
    ///
    /// Returns the downstream bound on suppression. A no-future report always goes to the sink.
    /// The sink must accept the report into the ordered stream before it returns success.
    pub fn publish<E>(
        &mut self,
        revision: u64,
        next_event: Option<WireTag>,
        accepted_grant: Option<WireTag>,
        send: impl FnOnce(u64, Option<WireTag>) -> Result<(), E>,
    ) -> Result<Option<WireTag>, E> {
        if let Some((next, grant)) = next_event.zip(accepted_grant) {
            if next.is_finite() && next <= self.dnet && next <= grant {
                self.skipped = Some((revision, next));
                return Ok(Some(self.dnet));
            }
        }
        send(revision, next_event)?;
        self.skipped = None;
        Ok(None)
    }

    /// Applies downstream advice (DNET). Restores the latest uncovered NET in stream order.
    ///
    /// Failed submission leaves the original revision available until the session fails or retries.
    pub fn advise<E>(
        &mut self,
        tag: WireTag,
        restore: impl FnOnce(u64, WireTag) -> Result<(), E>,
    ) -> Result<(), E> {
        self.dnet = tag;
        if let Some((revision, next)) = self.skipped {
            if next > tag {
                restore(revision, next)?;
                self.skipped = None;
            }
        }
        Ok(())
    }

    /// Tightens the local bound before a payload enters the ordered stream.
    ///
    /// Use the destination tag after route delay. Hold exclusive access through submission.
    pub fn before_payload(&mut self, destination: WireTag) {
        self.dnet = self.dnet.min(destination);
    }

    /// Retires a suppressed NET only after the stream accepts a cumulative completion (LTC).
    pub fn completed(&mut self, tag: WireTag) {
        if self.skipped.is_some_and(|(_, next)| next <= tag) {
            self.skipped = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A full outbound queue must not erase the only copy of an unsent revision.
    #[test]
    fn rejected_restoration_preserves_the_original_publication() {
        let mut reports = ReportState::default();
        let next = WireTag::finite(10, 1);
        let earlier = WireTag::finite(10, 0);
        reports.advise(next, |_, _| Ok::<_, ()>(())).unwrap();
        reports
            .publish(7, Some(next), Some(next), |_, _| Err("unexpected NET"))
            .unwrap();

        assert_eq!(reports.advise(earlier, |_, _| Err("full")), Err("full"));
        let mut sent = None;
        reports
            .advise(earlier, |revision, tag| {
                sent = Some((revision, tag));
                Ok::<_, ()>(())
            })
            .unwrap();
        assert_eq!(sent, Some((7, next)));
    }
}
