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

/// Internal adapter for the hosted deployment builder.
#[doc(hidden)]
pub trait DeliverySource {
    /// Indexed sources require prefetch and cannot support a termination guard.
    fn is_indexed(&self) -> bool {
        false
    }

    /// Validate completion before projecting a deployment.
    fn check(&self) -> Result<()>;
    /// Bind an independent cursor to the destination declaration.
    fn cursor(
        &self,
        owner: &Streams,
        destination: &PortId,
        ty: TypeId,
    ) -> Result<Box<dyn HostedPlayback>>;
}

impl DeliverySource for Recording {
    fn check(&self) -> Result<()> {
        self.complete_boundary().map(drop)
    }
    fn cursor(
        &self,
        owner: &Streams,
        destination: &PortId,
        ty: TypeId,
    ) -> Result<Box<dyn HostedPlayback>> {
        self.delivery_history(owner, destination, ty)?.playback()
    }
}

/// Storage work controlled by the execution owner outside reaction dispatch.
#[doc(hidden)]
pub trait Prefetch: Send + Sync {
    /// Fill the initial window before starting the execution clock.
    fn start(&self, wake: Box<dyn Fn() + Send>) -> Result<()>;
    /// Wait for data and lookahead only during logical execution.
    fn ready(&self) -> Result<()>;
    /// Interrupt readiness and capacity waits without joining under a callback.
    fn cancel(&self);
    /// Cancel blocked capacity waits and join the worker.
    fn stop(&self);
    /// Report storage errors, including errors that interrupted a physical wait.
    fn status(&self) -> Result<()>;
}

/// A hosted cursor retains the concrete payload's clone operation across type erasure.
pub trait HostedPlayback: Send + Sync {
    /// Memory playback needs no external worker.
    fn prefetch(&self) -> Option<Arc<dyn Prefetch>> {
        None
    }
    /// Return the next unconsumed delivery tag.
    fn next_tag(&self) -> Option<Tag>;
    /// Transfer a clone of the current occurrence to hosted storage at its exact tag.
    fn take_boxed(&mut self, tag: Tag) -> Option<Box<dyn Any + Send + Sync>>;
}

impl<T: Clone + Send + Sync + 'static> HostedPlayback for Playback<T> {
    fn next_tag(&self) -> Option<Tag> {
        self.next_tag()
    }
    fn take_boxed(&mut self, tag: Tag) -> Option<Box<dyn Any + Send + Sync>> {
        Some(Box::new(self.take_at(tag)?.clone()))
    }
}

impl Recording {
    /// Validate the required delivery and create a fresh cursor at application startup.
    pub fn delivery<T: 'static>(
        &self,
        owner: &Streams,
        destination: &PortId,
    ) -> Result<Playback<T>> {
        let events = self
            .delivery_history(owner, destination, TypeId::of::<T>())?
            .events()
            .downcast_ref::<Arc<Vec<RecordedEvent<T>>>>()
            .context("wrong delivery type")?;
        Playback::new(events.clone())
    }

    /// Check the declared type before handing an erased cursor to a hosted provider.
    pub fn hosted_delivery<T: 'static>(
        &self,
        owner: &Streams,
        destination: &PortId,
    ) -> Result<Box<dyn HostedPlayback>> {
        self.delivery_history(owner, destination, TypeId::of::<T>())?
            .playback()
    }

    /// Both cursor forms require the same declaration, coverage and shutdown evidence.
    pub(crate) fn delivery_history(
        &self,
        owner: &Streams,
        destination: &PortId,
        ty: TypeId,
    ) -> Result<&dyn History> {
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
        ensure!(stream.payload() == ty, "wrong delivery type");
        ensure!(
            stream.last_tag().is_none_or(|tag| tag < boundary),
            "cannot replay a shutdown delivery at {destination} ({boundary})"
        );
        Ok(stream.as_ref())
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
