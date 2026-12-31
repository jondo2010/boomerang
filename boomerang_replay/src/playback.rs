//! Finite input histories retain full logical tags and share immutable payloads.
use super::*;

/// Position in one strictly ordered scalar delivery stream.
#[derive(Clone)]
pub struct Playback<T> {
    /// Immutable history shared with the source recording.
    events: Arc<Vec<RecordedEvent<T>>>,
    /// Index of the first unconsumed delivery.
    next: usize,
}

impl Recording {
    /// Validate the required delivery and create a fresh cursor at application startup.
    pub fn delivery<T: 'static>(
        &self,
        owner: &Streams,
        destination: &PortId,
    ) -> Result<Playback<T>> {
        let boundary = self.complete_boundary()?;
        let i = self
            .index
            .get(&ObservationPoint::Delivery(destination.clone()))
            .with_context(|| format!("missing recorded delivery at {destination}"))?;
        let (origin, stream) = &self.streams[*i];
        ensure!(
            Arc::ptr_eq(&owner.0, origin),
            "incompatible recording for {destination}"
        );
        let events = stream
            .events()
            .downcast_ref::<Arc<Vec<RecordedEvent<T>>>>()
            .context("wrong delivery type")?;
        ensure!(
            events.last().is_none_or(|event| event.tag < boundary),
            "cannot replay a shutdown delivery at {destination} ({boundary})"
        );
        Playback::new(events.clone())
    }
}

impl<T> Playback<T> {
    /// A scalar input can carry only one delivery per full logical tag.
    pub fn new(events: Arc<Vec<RecordedEvent<T>>>) -> Result<Self> {
        ensure!(
            events.windows(2).all(|w| w[0].tag < w[1].tag),
            "recorded input requires strictly increasing delivery tags"
        );
        Ok(Self { events, next: 0 })
    }

    /// None means no more external work. Internal timers can continue.
    pub fn next_tag(&self) -> Option<Tag> {
        self.events.get(self.next).map(|event| event.tag)
    }

    /// Startup can precede the first delivery. Consume only at the exact recorded tag.
    pub fn take_at(&mut self, tag: Tag) -> Option<&T> {
        let event = self
            .events
            .get(self.next)
            .filter(|event| event.tag == tag)?;
        self.next += 1;
        Some(&event.value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    #[test]
    fn rejects_scalar_collisions_and_reversed_deliveries() {
        let first = Tag::new(Duration::ZERO, 1);
        for second in [first, Tag::ZERO] {
            let events = [first, second].map(|tag| RecordedEvent { tag, value: 1u32 });
            assert!(Playback::new(Arc::new(events.to_vec())).is_err());
        }
    }
}
