#![doc = include_str!("../README.md")]
#![deny(unsafe_code, missing_docs, clippy::missing_docs_in_private_items)]
use anyhow::{ensure, Context, Result};
use boomerang_identity::{ObservationPoint, PortId};
use boomerang_runtime::{
    sched::{lifecycle::StopRequest, machine::Terminal},
    time::Tag,
};
use std::{
    any::{Any, TypeId},
    collections::BTreeMap,
    marker::PhantomData,
    sync::Arc,
};

use tinymap::TinyMap;

tinymap::key_type!(StreamIndex);

#[cfg(feature = "persistence")]
mod declaration;
#[cfg(feature = "persistence")]
pub use capture::PersistentCapture;
#[cfg(feature = "persistence")]
pub use declaration::{
    Binding, DeclarationView, Declarations, PayloadCodec, PersistentPayload, Projection,
};
#[cfg(feature = "persistence")]
mod bundle;
#[cfg(feature = "persistence")]
pub use bundle::{Provenance, RecordingBundle};
mod capture;
mod comparison;
mod dependencies;
pub use dependencies::{DependencyPath, DependencySummary, RootLink};
mod intervals;
pub use intervals::{Interval, Intervals};
#[cfg(feature = "persistence")]
pub mod evidence;
mod playback;
mod policy;
mod report;
#[cfg(feature = "persistence")]
pub mod streaming;
mod validation;
pub use report::{
    Difference, FeedbackPolicy, Invalidation, OnDifference, ReplayReport, ReplayStop, Validity,
};
pub use validation::{Checks, Decision, Validation};
#[cfg(feature = "persistence")]
mod scenario;
pub use capture::{Capture, Recorder, Resolved};
pub use comparison::Comparison;
pub use playback::{DeliverySource, HostedPlayback, Playback, Prefetch};
pub use policy::validate_schedule;
#[doc(hidden)]
pub use policy::{verification_policy, PlaybackMode, PlaybackPlan};
#[cfg(feature = "persistence")]
pub use scenario::Scenario;

/// Identity shared by selectors from one application declaration.
#[derive(Default)]
pub struct Streams(
    Arc<()>,
    #[cfg(feature = "persistence")] declaration::Registry,
);

impl Streams {
    /// Check whether this declaration issued the typed handle.
    pub fn owns<T>(&self, stream: &Stream<T>) -> bool {
        Arc::ptr_eq(&self.0, &stream.owner)
    }

    /// Issue a typed selector after the authoring layer checks its port handle.
    pub fn stream<T>(&self, point: ObservationPoint) -> Stream<T> {
        Stream {
            owner: self.0.clone(),
            point,
            payload: PhantomData,
            #[cfg(feature = "persistence")]
            binding: None,
        }
    }
}

/// One accepted occurrence. Slice order preserves occurrence order at equal tags.
#[derive(Clone, Debug, PartialEq)]
pub struct RecordedEvent<T> {
    /// Logical delivery or publication tag, including the microstep.
    pub tag: Tag,
    /// Snapshot of the payload at this tag.
    pub value: T,
}

/// Selects one typed point from a particular application.
pub struct Stream<T> {
    /// Declaration identity prevents reads through handles from unrelated applications.
    owner: Arc<()>,
    /// Optional declaration binding for persistent selection.
    #[cfg(feature = "persistence")]
    binding: Option<Binding>,
    /// Delivery or publication selected during assembly.
    point: ObservationPoint,
    /// The concrete payload retained in this stream.
    payload: PhantomData<fn() -> T>,
}

/// Erase one stream, keeping its individual occurrences in typed storage.
trait History: Send + Sync {
    /// Count captured values for the canonical payload cache.
    #[cfg(feature = "persistence")]
    fn count(&self) -> usize;
    /// Retain immutable reference evidence after compilation.
    fn share(&self) -> Box<dyn History>;
    /// Read one occurrence without copying the payload.
    fn occurrence(&self, index: usize) -> Option<(Tag, &dyn Any)>;
    /// Retain a single divergent value in the report.
    fn snapshot(&self, value: &dyn Any) -> Result<report::Value>;
    /// Last accepted tag for strict input ordering and coverage checks.
    fn last_tag(&self) -> Option<Tag>;
    /// Keep the concrete clone operation available without a bound on the declared interface.
    fn playback(&self) -> Result<Box<dyn HostedPlayback>>;
    /// Borrow the typed event vector for the public read API.
    fn events(&self) -> &dyn Any;
    /// Retain the accepted payload while the scheduler still owns it.
    fn push(&mut self, tag: Tag, value: &dyn Any) -> Result<()>;
    /// Check the selected port against the payload before initialization.
    fn payload(&self) -> TypeId;
}

impl<T: Clone + 'static + Send + Sync> History for Arc<Vec<RecordedEvent<T>>> {
    #[cfg(feature = "persistence")]
    fn count(&self) -> usize {
        self.len()
    }
    fn share(&self) -> Box<dyn History> {
        Box::new(self.clone())
    }
    fn occurrence(&self, index: usize) -> Option<(Tag, &dyn Any)> {
        self.get(index).map(|e| (e.tag, &e.value as &dyn Any))
    }
    fn snapshot(&self, value: &dyn Any) -> Result<report::Value> {
        Ok(Arc::new(
            value
                .downcast_ref::<T>()
                .context("wrong validation payload")?
                .clone(),
        ))
    }
    fn playback(&self) -> Result<Box<dyn HostedPlayback>> {
        Ok(Box::new(Playback::new(self.clone())?))
    }
    fn last_tag(&self) -> Option<Tag> {
        self.last().map(|event| event.tag)
    }
    fn events(&self) -> &dyn Any {
        self
    }
    fn push(&mut self, tag: Tag, value: &dyn Any) -> Result<()> {
        let value = value
            .downcast_ref::<T>()
            .context("recording payload type mismatch")?;
        ensure!(
            self.last().is_none_or(|event| event.tag <= tag),
            "recorded stream regressed at {tag}"
        );
        Arc::get_mut(self)
            .context("cannot append to a shared recording")?
            .push(RecordedEvent {
                tag,
                value: value.clone(),
            });
        Ok(())
    }
    fn payload(&self) -> TypeId {
        TypeId::of::<T>()
    }
}

/// Authored coverage and execution termination are mutually exclusive.
#[derive(Clone, Copy)]
enum End {
    /// Effective terminal state, boundary and verification cutoff flag.
    Execution(Terminal, Tag, bool),
    /// Exclusive coverage of authored inputs.
    #[cfg(feature = "persistence")]
    Scenario(Tag),
}

impl End {
    /// Last evidence boundary, even for an aborted or guarded execution.
    fn boundary(self) -> Tag {
        match self {
            Self::Execution(_, tag, _) => tag,
            #[cfg(feature = "persistence")]
            Self::Scenario(tag) => tag,
        }
    }
}

/// Captures all selected streams from startup until a common completion boundary.
/// Payloads must clone into independent snapshots or immutable shared values.
#[derive(Default)]
pub struct Recording {
    /// Optional for authored scenarios and legacy recordings.
    dependencies: Option<Box<DependencySummary>>,
    /// Retain the declaration even for an empty selection.
    owner: Arc<()>,
    /// Stable lookup for point selectors.
    index: BTreeMap<ObservationPoint, StreamIndex>,
    /// Origin and typed storage in activation order.
    streams: TinyMap<StreamIndex, (Arc<()>, Box<dyn History>)>,
    /// Persistent selections retain codecs through sealing.
    #[cfg(feature = "persistence")]
    bindings: Option<tinymap::TinySecondaryMap<StreamIndex, Binding>>,
    /// Canonical payloads already encoded during active feedback verification.
    #[cfg(feature = "persistence")]
    validated: BTreeMap<StreamIndex, Vec<Option<Arc<[u8]>>>>,
    /// Logical stop requests in acceptance order.
    requests: Vec<(Tag, StopRequest)>,
    /// Shared end evidence. Capture starts at zero and fails the run on any lost occurrence.
    end: Option<End>,
}

impl Recording {
    /// Start an empty in-memory stream selection.
    pub fn in_memory() -> Capture {
        Capture::default()
    }

    /// Check selection membership under the original or restored declaration.
    pub fn contains<T: 'static>(&self, stream: &Stream<T>) -> Result<bool> {
        ensure!(Arc::ptr_eq(&self.owner, &stream.owner), "foreign stream");
        if !self.index.contains_key(&stream.point) {
            return Ok(false);
        }
        self.events(stream)?;
        Ok(true)
    }

    /// Read the accepted values of a selected stream after sealing.
    pub fn events<T: 'static>(&self, stream: &Stream<T>) -> Result<&[RecordedEvent<T>]> {
        self.end.context("recording is incomplete")?;
        let i = *self
            .index
            .get(&stream.point)
            .context("stream was not captured")?;
        let (owner, data) = &self.streams[i];
        ensure!(Arc::ptr_eq(owner, &stream.owner), "foreign stream");
        Ok(data
            .events()
            .downcast_ref::<Arc<Vec<RecordedEvent<T>>>>()
            .context("wrong stream type")?
            .as_slice())
    }

    /// Return the exclusive input horizon only for authored scenarios.
    pub fn scenario_horizon(&self) -> Option<Tag> {
        match self.end {
            #[cfg(feature = "persistence")]
            Some(End::Scenario(tag)) => Some(tag),
            _ => None,
        }
    }

    /// Extract actual shutdown evidence for execution-only consumers.
    fn execution(&self) -> Option<(Terminal, Tag, bool)> {
        match self.end {
            Some(End::Execution(terminal, tag, guarded)) => Some((terminal, tag, guarded)),
            _ => None,
        }
    }

    /// A verification cutoff never supplies complete source evidence.
    pub fn complete_boundary(&self) -> Result<Tag> {
        if let Some(horizon) = self.scenario_horizon() {
            return Ok(horizon);
        }
        let (terminal, boundary, guarded) = self.execution().context("incomplete recording")?;
        ensure!(
            !guarded,
            "verification limit reached at {boundary} without application shutdown"
        );
        ensure!(
            matches!(terminal, Terminal::Graceful | Terminal::Idle),
            "incomplete recording at {boundary}"
        );
        Ok(boundary)
    }

    /// Original publication type before persistence projection.
    #[cfg(feature = "persistence")]
    #[doc(hidden)]
    pub fn payload_type(&self, point: &ObservationPoint) -> Result<TypeId> {
        let i = *self.index.get(point).context("missing reference stream")?;
        Ok(self
            .bindings
            .as_ref()
            .and_then(|b| b.get(i))
            .context("missing codec")?
            .codec
            .ty)
    }
    /// Strict replay needs an application stop to reproduce.
    pub fn requested_boundary(&self) -> Result<Tag> {
        let boundary = self.complete_boundary()?;
        ensure!(
            matches!(self.execution(), Some((Terminal::Graceful, _, _)))
                && !self.requests.is_empty(),
            "missing application shutdown"
        );
        Ok(boundary)
    }
}

impl<T> Stream<T> {
    /// Stable observation identity without the local owner token.
    pub fn point(&self) -> &ObservationPoint {
        &self.point
    }
}
