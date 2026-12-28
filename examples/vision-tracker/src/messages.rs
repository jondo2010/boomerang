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
use std::{sync::Arc, time::Duration};

#[derive(Debug)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

/// Classification shared by the tracking policy and the display.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ObjectClass {
    Person,
    Other(&'static str),
}

impl ObjectClass {
    pub fn label(self) -> &'static str {
        match self {
            Self::Person => "person",
            Self::Other(label) => label,
        }
    }
}

#[derive(Clone, Debug)]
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

#[derive(Debug)]
pub struct Observation {
    pub frame: Frame,
    pub latency: Duration,
    pub stale: bool,
    pub detections: Vec<Detection>,
}

#[derive(Clone, Debug)]
pub struct Frame {
    pub id: u64,
    pub captured: Duration,
    pub image: Arc<Image>,
}

impl PortPayload for Frame {
    const KEY: SchemaKey = SchemaKey::new("vision-tracker/frame/v1");
}

#[derive(Clone, Debug)]
pub struct Status {
    pub observation: Option<Arc<Observation>>,
    pub fresh_age: Option<Duration>,
    pub mode: Phase,
    pub visible: bool,
    pub busy: bool,
    pub skipped: u64,
    pub submitted: u64,
}

impl PortPayload for Status {
    const KEY: SchemaKey = SchemaKey::new("vision-tracker/status/v1");
}
