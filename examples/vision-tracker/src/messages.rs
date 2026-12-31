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

#[derive(Clone, Debug)]
pub struct Reply {
    pub id: u64,
    pub detections: Result<Vec<Detection>, String>,
}

impl PortPayload for Reply {
    const KEY: SchemaKey = SchemaKey::new("vision-tracker/reply/v1");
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

#[derive(Facet, PortPayload, Clone, Debug, PartialEq)]
#[payload(persistent, key = "vision-tracker/status/v1")]
pub struct Status {
    pub observation: Option<Arc<Observation>>,
    #[facet(proxy = boomerang_codec::OptionalDurationProxy)]
    pub fresh_age: Option<Duration>,
    pub mode: Phase,
    pub visible: bool,
    pub busy: bool,
    pub skipped: u64,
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

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Settings {
    pub person: bool,
    pub delay: Duration,
}

impl PortPayload for Settings {
    const KEY: SchemaKey = SchemaKey::new("vision-tracker/settings/v1");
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
