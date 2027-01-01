//! Canonical Postcard for hosted recordings.
mod postcard;
mod schema;

pub use postcard::{check_payload_size, decode, decoded_bytes, encode, encode_bounded, validate};
pub use schema::{schema, Schema};

pub use anyhow::Result;
use facet::Facet;
use std::time::Duration;

/// Postcard field proxy for a duration with normalized nanoseconds.
#[derive(Facet)]
pub struct DurationProxy(u64, u32);

impl From<&Duration> for DurationProxy {
    fn from(value: &Duration) -> Self {
        Self(value.as_secs(), value.subsec_nanos())
    }
}
impl TryFrom<DurationProxy> for Duration {
    type Error = &'static str;
    fn try_from(value: DurationProxy) -> Result<Self, Self::Error> {
        if value.1 >= 1_000_000_000 {
            return Err("invalid duration nanoseconds");
        }
        Ok(Self::new(value.0, value.1))
    }
}

/// Postcard field proxy for an optional duration.
#[derive(Facet)]
pub struct OptionalDurationProxy(Option<DurationProxy>);
impl From<&Option<Duration>> for OptionalDurationProxy {
    fn from(value: &Option<Duration>) -> Self {
        Self(value.as_ref().map(DurationProxy::from))
    }
}
impl TryFrom<OptionalDurationProxy> for Option<Duration> {
    type Error = &'static str;
    fn try_from(value: OptionalDurationProxy) -> Result<Self, Self::Error> {
        value.0.map(Duration::try_from).transpose()
    }
}
