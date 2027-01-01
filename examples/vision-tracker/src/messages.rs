//! Data exchanged by the camera, tracker, inference and display reactors.
#![cfg_attr(
    not(feature = "live"),
    expect(
        dead_code,
        reason = "Only the live adapters read the image and visualization fields"
    )
)]
use crate::policy::Phase;
use boomerang::prelude::{PortPayload, SchemaKey};
use facet::Facet;
use std::{sync::Arc, time::Duration};

#[derive(Facet, PartialEq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}x{} RGB ({} bytes)",
            self.width,
            self.height,
            self.rgb.len()
        )
    }
}

/// Classification shared by the tracking policy and the display.
#[derive(Facet, Clone, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum ObjectClass {
    Person,
    Other(String),
}

impl ObjectClass {
    pub fn label(&self) -> &str {
        match self {
            Self::Person => "person",
            Self::Other(label) => label,
        }
    }
}

#[derive(Facet, Clone, Debug, PartialEq)]
pub struct Detection {
    pub class: ObjectClass,
    pub confidence: f32,
    pub min: [f32; 2],
    pub size: [f32; 2],
}

/// Detector result for the outstanding frame.
#[derive(Facet, Clone, Debug, PartialEq)]
pub struct Reply {
    /// Requested frame identifier.
    pub id: u64,
    /// Detections or the detector error.
    pub detections: Result<Vec<Detection>, String>,
}

// Canonical Postcard supports tagged enums. Keep Result at the application boundary.
#[derive(Facet)]
#[repr(u8)]
enum RecordedReply {
    Success(u64, Vec<Detection>),
    Failure(u64, String),
}

impl boomerang::PersistentPayload for Reply {}

impl PortPayload for Reply {
    const KEY: SchemaKey = SchemaKey::new("vision-tracker/reply/v1");

    fn persistence() -> Option<boomerang::PayloadCodec> {
        let mut codec = boomerang::PayloadCodec::of::<Self>();
        codec.schema = boomerang_codec::schema::<RecordedReply>;
        codec.encode = |value| {
            let reply = value
                .downcast_ref::<Reply>()
                .ok_or_else(|| anyhow::anyhow!("expected detector reply"))?;
            boomerang_codec::encode(&match &reply.detections {
                Ok(items) => RecordedReply::Success(reply.id, items.clone()),
                Err(error) => RecordedReply::Failure(reply.id, error.clone()),
            })
        };
        codec.decode = |bytes| {
            let (id, detections) = match boomerang_codec::decode(bytes)? {
                RecordedReply::Success(id, items) => (id, Ok(items)),
                RecordedReply::Failure(id, error) => (id, Err(error)),
            };
            Ok(Box::new(Reply { id, detections }))
        };
        Some(codec)
    }
}

#[derive(Facet, Debug, PartialEq)]
pub struct Observation {
    pub frame: Frame,
    #[facet(proxy = boomerang_codec::DurationProxy)]
    pub latency: Duration,
    pub stale: bool,
    pub detections: Vec<Detection>,
}

#[derive(Facet, PortPayload, Clone, Debug, PartialEq)]
#[payload(persistent, key = "vision-tracker/frame/v1")]
pub struct Frame {
    pub id: u64,
    #[facet(proxy = boomerang_codec::DurationProxy)]
    pub captured: Duration,
    pub image: Arc<Image>,
}

/// One watchdog publication before the display filters repeated updates.
#[derive(Facet, PortPayload, Clone, Debug, PartialEq)]
#[payload(persistent, key = "vision-tracker/status/v1")]
pub struct Status {
    /// Most recent completed reply, including a stale result.
    pub observation: Option<Arc<Observation>>,
    /// Time since capture of the last frame with a fresh result.
    #[facet(proxy = boomerang_codec::OptionalDurationProxy)]
    pub fresh_age: Option<Duration>,
    /// Policy mode at the watchdog tick.
    pub mode: Phase,
    /// Whether the last person detection remains within the budget.
    pub visible: bool,
    /// Whether a request still awaits its reply.
    pub busy: bool,
    /// Cumulative number of frame IDs skipped between requests.
    pub skipped: u64,
    /// Most recent requested frame ID, or zero before the first request.
    pub submitted: u64,
}

#[derive(Facet, PortPayload, Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
#[payload(persistent, key = "vision-tracker/command/v1")]
pub enum Command {
    Person,
    Delay,
    Quit,
}

/// Control settings for the active camera and detector.
#[derive(Facet, PortPayload, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[payload(persistent, key = "vision-tracker/settings/v1")]
pub struct Settings {
    /// Show a person in the synthetic scene.
    pub person: bool,
    /// Added inference latency.
    #[facet(proxy = boomerang_codec::DurationProxy)]
    pub delay: Duration,
}

#[derive(Clone)]
pub struct Update {
    pub at: Duration,
    pub status: Status,
    pub settings: Settings,
}

impl PortPayload for Update {
    const KEY: SchemaKey = SchemaKey::new("vision-tracker/update/v1");
}
