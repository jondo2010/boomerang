//! Camera sources for device frames and synthetic scenes.
use crate::{
    controls::Settings,
    messages::{Frame, Image},
    synthetic,
    tracker::Clock,
    worker::{Device, OpenDevice, Worker},
};
use boomerang::prelude::*;
use std::{
    sync::{Arc, Mutex},
    time::Instant,
};

pub type ReadFrame = Box<dyn FnMut() -> anyhow::Result<(Instant, Image)> + Send>;

#[derive(Default, Interface)]
pub struct CameraPorts {
    pub settings: Input<Settings>,
    pub frame: Output<Frame>,
}

#[derive(Default, Resources)]
pub(crate) struct CameraEvents {
    ready: Physical<()>,
    failed: Physical<()>,
}

#[derive(Reactor)]
#[reactor(interface = CameraPorts, resources = CameraEvents, config = (Instant, OpenDevice<ReadFrame>))]
pub(crate) struct Camera {
    latest: Arc<Mutex<Option<Frame>>>,
    _worker: Worker,
}

#[reactions]
impl Camera {
    #[init(fallible)]
    fn new(
        config: (Instant, OpenDevice<ReadFrame>),
        #[sender(ready)] ready: PhysicalSender<()>,
        #[sender(failed)] failed: PhysicalSender<()>,
    ) -> Result<Self, Error> {
        let (start, open) = config;
        let Device {
            operation: mut capture,
            stop,
        } = open().map_err(|error| {
            eprintln!("Cannot open camera: {error:#}");
            "camera initialization failed"
        })?;
        let latest = Arc::new(Mutex::new(None));
        let slot = latest.clone();
        let worker = Worker::start(stop, move || {
            for id in 1.. {
                let (captured, image) = match capture() {
                    Ok(sample) => sample,
                    Err(error) => {
                        // Shutdown also interrupts a blocked read. The inbox then rejects the error.
                        if failed.send(()).is_ok() {
                            eprintln!("Camera failed: {error:#}");
                        }
                        break;
                    }
                };
                let frame = Frame {
                    id,
                    captured: captured.saturating_duration_since(start),
                    image: Arc::new(image),
                };
                // A notification covers all replacements until the reaction takes the frame.
                let notify = slot.lock().unwrap().replace(frame).is_none();
                if notify && ready.send(()).is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            latest,
            _worker: worker,
        })
    }

    #[reaction]
    fn fail(&self, #[trigger(failed)] _: &()) -> ReactionResult {
        Err("camera capture failed")
    }

    #[reaction]
    fn receive(&self, #[trigger(ready)] _: &(), mut frame: Out<Frame>) -> ReactionResult {
        let latest = self
            .latest
            .lock()
            .unwrap()
            .take()
            .ok_or("missing camera frame")?;
        frame.set(latest)
    }
}

#[derive(Resources)]
pub struct Capture {
    tick: Timer,
}

pub const FRAME_PERIOD_NS: u64 = 33_333_334;

impl Default for Capture {
    fn default() -> Self {
        Self {
            tick: Timer::periodic(FRAME_PERIOD_NS),
        }
    }
}

#[derive(Reactor)]
#[reactor(interface = CameraPorts, resources = Capture, config = Clock)]
pub struct SyntheticCamera {
    clock: Clock,
    id: u64,
    image: Arc<Image>,
}

#[reactions]
impl SyntheticCamera {
    #[init]
    fn new(clock: Clock) -> Self {
        Self {
            clock,
            id: 0,
            image: Arc::new(synthetic::scene(false)),
        }
    }

    #[reaction]
    fn scene(&mut self, #[trigger(settings)] settings: &Settings) {
        self.image = Arc::new(synthetic::scene(settings.person));
    }

    #[reaction(tick)]
    fn capture(&mut self, tag: Tag, mut frame: Out<Frame>) -> ReactionResult {
        self.id += 1;
        frame.set(Frame {
            id: self.id,
            captured: self.clock.now(tag),
            image: Arc::clone(&self.image),
        })
    }
}
