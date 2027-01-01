//! Data exchanged by the camera, tracker, inference and display reactors.
#![cfg_attr(
    not(feature = "live"),
    expect(
        dead_code,
        reason = "Only the live adapters read the image and visualization fields"
    )
)]
use crate::policy::Phase;
use anyhow::{ensure, Result};
use boomerang::prelude::{PortPayload, SchemaKey, Tag};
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
#[derive(Facet, PortPayload, Clone, Debug, PartialEq)]
#[payload(persistent, key = "vision-tracker/reply/v1")]
pub struct Reply {
    /// Requested frame identifier.
    pub id: u64,
    /// Detections or the detector error.
    pub detections: DetectorResult,
}

#[derive(Facet, Clone, Debug, PartialEq)]
#[repr(u8)]
pub enum DetectorResult {
    Detections(Vec<Detection>),
    Error(String),
}

impl From<Result<Vec<Detection>, String>> for DetectorResult {
    fn from(value: Result<Vec<Detection>, String>) -> Self {
        match value {
            Ok(d) => Self::Detections(d),
            Err(e) => Self::Error(e),
        }
    }
}

#[derive(Debug, PartialEq)]
pub struct Observation {
    pub frame: Frame,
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
#[derive(PortPayload, Clone, Debug, PartialEq)]
#[payload(key = "vision-tracker/status/v1")]
pub struct Status {
    /// Most recent completed reply, including a stale result.
    pub observation: Option<Arc<Observation>>,
    /// Time since capture of the last frame with a fresh result.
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

/// Check the tracker arithmetic preconditions before deployment.
#[derive(Default)]
pub(crate) struct FrameOrder {
    last_id: u64,
    last_capture: Duration,
}

impl FrameOrder {
    fn check(&mut self, id: u64, captured: Duration) -> Result<()> {
        anyhow::ensure!(
            id > self.last_id,
            "expected frame ID above {}, got {id}",
            self.last_id
        );
        anyhow::ensure!(
            captured >= self.last_capture,
            "capture time regressed at frame {id}"
        );
        self.last_id = id;
        self.last_capture = captured;
        Ok(())
    }
}

#[test]
fn replay_frame_order() {
    for (samples, valid) in [
        ([(1, 2), (3, 2)], true),
        ([(0, 1), (2, 2)], false),
        ([(2, 1), (2, 2)], false),
        ([(2, 1), (1, 2)], false),
        ([(1, 2), (2, 1)], false),
    ] {
        let mut order = FrameOrder::default();
        let actual = samples
            .into_iter()
            .try_for_each(|(id, ms)| order.check(id, Duration::from_millis(ms)));
        assert_eq!(actual.is_ok(), valid, "{samples:?}");
    }
}

impl FrameOrder {
    pub(crate) fn validate(&mut self, tag: Tag, frame: &Frame) -> Result<()> {
        ensure!(
            frame.captured <= tag.offset(),
            "invalid capture offset for frame {} at {tag:?}",
            frame.id
        );
        let image = &frame.image;
        ensure!(
            (1..=8192).contains(&image.width)
                && (1..=8192).contains(&image.height)
                && image.rgb.len() == (image.width * image.height * 3) as usize,
            "invalid RGB image in frame {}",
            frame.id
        );
        self.check(frame.id, frame.captured)
    }
}

#[derive(Default)]
pub(crate) struct CommandOrder {
    quit: bool,
}

impl CommandOrder {
    pub(crate) fn validate(&mut self, tag: Tag, command: &Command) -> Result<()> {
        ensure!(!self.quit, "command after Quit at {tag:?}");
        self.quit = *command == Command::Quit;
        Ok(())
    }

    pub(crate) fn finish(&self) -> Result<()> {
        ensure!(self.quit, "camera session requires Quit");
        Ok(())
    }
}

#[test]
fn reject_future_capture_incomplete_rgb_and_invalid_quit_order() -> Result<()> {
    let mut frames = FrameOrder::default();
    let mut commands = CommandOrder::default();
    let tag = Tag::new(Duration::from_millis(30), 0);
    let mut frame = Frame {
        id: 7,
        captured: Duration::from_millis(10),
        image: crate::scene(false).into(),
    };
    assert!(frames.validate(Tag::ZERO, &frame).is_err());
    Arc::get_mut(&mut frame.image).unwrap().rgb.pop();
    assert!(frames.validate(tag, &frame).is_err());
    assert!(commands.finish().is_err());
    commands.validate(tag, &Command::Quit)?;
    assert!(commands.validate(tag, &Command::Delay).is_err());
    Ok(())
}

/// A watchdog expiration requests degradation at this decision tag.
#[derive(Facet, PortPayload, Clone, Debug, PartialEq)]
#[payload(persistent, key = "vision-tracker/watchdog/v1")]
pub struct WatchdogDecision {
    pub previous: Phase,
    pub id: u64,
}

/// The policy can request a later transition through the select action.
#[derive(Facet, PortPayload, Clone, Debug, PartialEq)]
#[payload(persistent, key = "vision-tracker/decision/v1")]
pub struct ReplyDecision {
    pub id: u64,
    pub stale: bool,
    pub previous: Phase,
    pub selected: Phase,
}

/// RGB bytes occur only on the original delivery.
#[derive(Facet, Clone, Debug, PartialEq)]
pub(crate) struct FrameRef {
    pub id: u64,
    #[facet(proxy=boomerang_codec::DurationProxy)]
    captured: Duration,
    width: u32,
    height: u32,
    digest: [u8; 32],
}
impl boomerang::PersistentPayload for FrameRef {}
impl boomerang::Projection<Frame> for FrameRef {
    const KEY: &'static str = "vision-tracker/frame-ref/v1";
    fn project(frame: &Frame) -> Self {
        use std::{cell::RefCell, sync::Weak};
        type Entry = (Weak<Image>, [u8; 32]);
        // Keep only immutable image identities. A weak reference prevents address reuse.
        thread_local! {static CACHE:RefCell<Vec<Entry>>=const{RefCell::new(Vec::new())};}
        let image = &frame.image;
        let digest = CACHE.with_borrow_mut(|cache| {
            cache.retain(|(key, _)| key.strong_count() != 0);
            let key = Arc::downgrade(image);
            if let Some((_, hash)) = cache.iter().find(|(old, _)| old.ptr_eq(&key)) {
                return *hash;
            }
            let hash = *blake3::hash(&image.rgb).as_bytes();
            if cache.len() == 3 {
                cache.remove(0);
            }
            cache.push((key, hash));
            hash
        });
        Self {
            id: frame.id,
            captured: frame.captured,
            width: image.width,
            height: image.height,
            digest,
        }
    }
}

#[derive(Facet, Clone)]
struct ObservationEvidence {
    frame: FrameRef,
    #[facet(proxy=boomerang_codec::DurationProxy)]
    latency: Duration,
    stale: bool,
    detections: Vec<Detection>,
}

#[derive(Facet, Clone)]
pub(crate) struct StatusEvidence {
    observation: Option<ObservationEvidence>,
    #[facet(proxy=boomerang_codec::OptionalDurationProxy)]
    fresh_age: Option<Duration>,
    mode: Phase,
    visible: bool,
    busy: bool,
    skipped: u64,
    submitted: u64,
}
impl boomerang::PersistentPayload for StatusEvidence {}
impl boomerang::Projection<Status> for StatusEvidence {
    const KEY: &'static str = "vision-tracker/status-ref/v1";
    fn project(status: &Status) -> Self {
        Self {
            observation: status.observation.as_ref().map(|o| ObservationEvidence {
                frame: FrameRef::project(&o.frame),
                latency: o.latency,
                stale: o.stale,
                detections: o.detections.clone(),
            }),
            fresh_age: status.fresh_age,
            mode: status.mode,
            visible: status.visible,
            busy: status.busy,
            skipped: status.skipped,
            submitted: status.submitted,
        }
    }
}

/// Validate references with the same bounded lifetimes as the tracker.
#[derive(Default)]
pub(crate) struct FrameHistory {
    pending: Option<FrameRef>,
    outstanding: Option<FrameRef>,
    observed: Option<FrameRef>,
}
impl FrameHistory {
    pub fn bind(
        profiles: &mut boomerang::InputProfiles<'_, crate::LiveConfig>,
        frame: &boomerang::Stream<Frame>,
        request: &boomerang::Stream<Frame>,
        reply: &boomerang::Stream<Reply>,
        status: &boomerang::Stream<Status>,
    ) -> Result<()> {
        use boomerang::Projection;
        use std::{cell::RefCell, rc::Rc};
        let state = Rc::new(RefCell::new(Self::default()));
        let frames = state.clone();
        profiles.check(frame, move |_, f: &Frame| {
            frames.borrow_mut().pending = Some(FrameRef::project(f));
            Ok(())
        })?;
        let requests = state.clone();
        profiles.check(request, move |_, r: &FrameRef| {
            requests.borrow_mut().request(r)
        })?;
        let replies = state.clone();
        profiles.check(reply, move |_, r: &Reply| {
            let mut h = replies.borrow_mut();
            let job = h
                .outstanding
                .take()
                .ok_or_else(|| anyhow::anyhow!("reply without request"))?;
            ensure!(
                job.id == r.id && matches!(r.detections, DetectorResult::Detections(_)),
                "invalid detector reply {}",
                r.id
            );
            h.observed = Some(job);
            Ok(())
        })?;
        profiles.check(status, move |_, s: &StatusEvidence| {
            ensure!(
                s.observation.as_ref().map(|o| &o.frame) == state.borrow().observed.as_ref(),
                "status references an unknown frame"
            );
            Ok(())
        })
    }
    fn request(&mut self, r: &FrameRef) -> Result<()> {
        ensure!(
            self.outstanding.is_none() && self.pending.as_ref() == Some(r),
            "request references an unexpected frame {}",
            r.id
        );
        self.outstanding = self.pending.take();
        Ok(())
    }
}

#[test]
fn frame_identity_includes_pixels_and_stays_compact() -> Result<()> {
    use boomerang::Projection;
    let frame = |pixel| Frame {
        id: 4,
        captured: Duration::ZERO,
        image: Arc::new(Image {
            width: 64,
            height: 64,
            rgb: vec![pixel; 64 * 64 * 3],
        }),
    };
    let original = frame(1);
    let reference = FrameRef::project(&original);
    assert!(boomerang_codec::encode(&reference)?.len() < 80);
    let mut history = FrameHistory {
        pending: Some(reference.clone()),
        ..Default::default()
    };
    assert!(history.request(&FrameRef::project(&frame(2))).is_err());
    history.request(&FrameRef::project(&original))
}
