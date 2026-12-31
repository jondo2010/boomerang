//! Hold each observation until the next occurrence or the recording boundary.
use super::{RecordedEvent, Recording, Stream, Tag};
use anyhow::Result;
use std::time::Duration;

/// A half-open logical interval. Equal endpoints preserve occurrence order.
pub struct Interval<'a, T> {
    /// Inclusive start tag.
    pub start: Tag,
    /// Exclusive end tag.
    pub end: Tag,
    /// Most recent value, or absence before the first observation.
    pub value: Option<&'a T>,
}

impl<T> Interval<'_, T> {
    /// Elapsed logical time. Microsteps take no time.
    pub fn duration(&self) -> Duration {
        self.end.offset() - self.start.offset()
    }
}

/// An initial interval of absence followed by one interval per occurrence.
pub struct Intervals<'a, T> {
    /// Events that still need an interval.
    remaining: std::slice::Iter<'a, RecordedEvent<T>>,
    /// Start of the next interval, or None after the final interval.
    start: Option<Tag>,
    /// Value held at the start of the next interval.
    value: Option<&'a T>,
    /// End of the complete history.
    boundary: Tag,
}

impl Recording {
    /// Borrow the complete stream as intervals from tag zero through its boundary.
    /// Retain repeated values and zero-duration intervals, including initial absence.
    pub fn intervals<T: 'static>(&self, stream: &Stream<T>) -> Result<Intervals<'_, T>> {
        Ok(Intervals {
            remaining: self.events(stream)?.iter(),
            start: Some(Tag::ZERO),
            value: None,
            boundary: self.complete_boundary()?,
        })
    }
}

impl<'a, T> Iterator for Intervals<'a, T> {
    type Item = Interval<'a, T>;

    fn next(&mut self) -> Option<Self::Item> {
        let start = self.start?;
        let value = self.value;
        let event = self.remaining.next();
        self.start = event.map(|e| e.tag);
        self.value = event.map(|e| &e.value);
        Some(Interval {
            start,
            end: self.start.unwrap_or(self.boundary),
            value,
        })
    }
}
