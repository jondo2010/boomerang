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

mod capture;
mod comparison;
mod playback;
mod policy;
pub use capture::{Capture, Recorder, Resolved};
pub use comparison::Comparison;
pub use playback::Playback;
pub use policy::validate_schedule;

/// Identity shared by selectors from one application declaration.
#[derive(Default)]
pub struct Streams(Arc<()>);

impl Streams {
    /// Issue a typed selector after the authoring layer checks its port handle.
    pub fn stream<T>(&self, point: ObservationPoint) -> Stream<T> {
        Stream {
            owner: self.0.clone(),
            point,
            payload: PhantomData,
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
    /// Delivery or publication selected during assembly.
    point: ObservationPoint,
    /// The concrete payload retained in this stream.
    payload: PhantomData<fn() -> T>,
}

/// Erase one stream, keeping its individual occurrences in typed storage.
trait History: Send + Sync {
    /// Borrow the typed event vector for the public read API.
    fn events(&self) -> &dyn Any;
    /// Retain the accepted payload while the scheduler still owns it.
    fn push(&mut self, tag: Tag, value: &dyn Any) -> Result<()>;
    /// Check the selected port against the payload before initialization.
    fn payload(&self) -> TypeId;
}

impl<T: Clone + 'static + Send + Sync> History for Arc<Vec<RecordedEvent<T>>> {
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

/// Captures all selected streams from startup until a common completion boundary.
/// Payloads must clone into independent snapshots or immutable shared values.
#[derive(Default)]
pub struct Recording {
    /// Stable lookup for point selectors.
    index: BTreeMap<ObservationPoint, StreamIndex>,
    /// Origin and typed storage in activation order.
    streams: TinyMap<StreamIndex, (Arc<()>, Box<dyn History>)>,
    /// Logical stop requests in acceptance order.
    requests: Vec<(Tag, StopRequest)>,
    /// Shared end evidence. Capture starts at zero and fails the run on any lost occurrence.
    end: Option<(Terminal, Tag, bool)>,
}

impl Recording {
    /// Start an empty in-memory stream selection.
    pub fn in_memory() -> Capture {
        Capture::default()
    }

    /// Read the accepted values of a selected stream after execution.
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

    /// A verification cutoff never supplies complete source evidence.
    pub fn complete_boundary(&self) -> Result<Tag> {
        let (terminal, boundary, guarded) = self.end.context("incomplete recording")?;
        ensure!(
            !guarded && matches!(terminal, Terminal::Graceful | Terminal::Idle),
            "incomplete recording at {boundary}"
        );
        Ok(boundary)
    }

    /// Strict replay needs an application stop to reproduce.
    pub fn requested_boundary(&self) -> Result<Tag> {
        let boundary = self.complete_boundary()?;
        ensure!(
            matches!(self.end, Some((Terminal::Graceful, _, _))) && !self.requests.is_empty(),
            "missing application shutdown"
        );
        Ok(boundary)
    }
}
