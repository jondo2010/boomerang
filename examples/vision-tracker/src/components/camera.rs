//! Camera sources for device frames and synthetic scenes.
use crate::{
    interfaces::CameraPorts,
    messages::{Frame, Image, Settings},
    synthetic,
    worker::{Device, OpenDevice, Worker},
};
use boomerang::prelude::*;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

pub type ReadFrame = Box<dyn FnMut(&ExecutionClock) -> anyhow::Result<(Duration, Image)> + Send>;

#[derive(Default, Resources)]
pub(crate) struct CameraEvents {
    ready: Physical<()>,
    retry: Logical<()>,
    failed: Physical<()>,
}

#[derive(Reactor)]
#[reactor(interface = CameraPorts, resources = CameraEvents, config = OpenDevice<ReadFrame>)]
pub(crate) struct Camera {
    latest: Arc<Mutex<Option<Frame>>>,
    _worker: Worker,
}

#[reactions]
impl Camera {
    #[init(fallible)]
    fn new(
        open: OpenDevice<ReadFrame>,
        #[clock] clock: ExecutionClock,
        #[sender(ready)] ready: PhysicalSender<()>,
        #[sender(failed)] failed: PhysicalSender<()>,
    ) -> Result<Self, Error> {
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
                let (captured, image) = match capture(&clock) {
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
                    captured,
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

    #[reaction(ready, retry)]
    fn receive(
        &self,
        tag: Tag,
        #[read(ready)] _: Option<&()>,
        #[schedule(retry)] mut retry: Schedule<()>,
        mut frame: Out<Frame>,
    ) -> ReactionResult {
        let mut slot = self.latest.lock().unwrap();
        let captured = slot.as_ref().ok_or("missing camera frame")?.captured;
        // A replacement can arrive after admission of the original notification.
        // Keep the slot occupied until the scheduler reaches its capture offset.
        if captured > tag.offset() {
            let delay = (captured - tag.offset())
                .as_nanos()
                .try_into()
                .map_err(|_| "camera timestamp exceeds logical range")?;
            retry.after(delay, ())?;
            return Ok(());
        }
        frame.set(slot.take().unwrap())
    }
}

#[derive(Resources)]
pub struct Capture {
    #[default(Timer::every(synthetic::FRAME_PERIOD))]
    tick: Timer,
}

#[derive(Reactor)]
#[reactor(interface = CameraPorts, resources = Capture)]
pub struct SyntheticCamera {
    id: u64,
    image: Arc<Image>,
}

#[reactions]
impl SyntheticCamera {
    #[init]
    fn new(_: ()) -> Self {
        Self {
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
            captured: tag.offset(),
            image: Arc::clone(&self.image),
        })
    }
}

#[cfg(test)]
pub(crate) mod controlled {
    use super::*;
    use std::sync::mpsc::Receiver;

    /// Delay the first slot read until the capture worker replaces its pending frame.
    #[derive(Reactor)]
    #[reactor(interface = CameraPorts, resources = CameraEvents, config = (OpenDevice<ReadFrame>, Receiver<()>))]
    pub(crate) struct ControlledCamera {
        camera: Camera,
        replaced: Receiver<()>,
        pub delivered: Option<Tag>,
    }

    #[reactions]
    impl ControlledCamera {
        #[init(fallible)]
        fn new(
            (open, replaced): (OpenDevice<ReadFrame>, Receiver<()>),
            #[clock] clock: ExecutionClock,
            #[sender(ready)] ready: PhysicalSender<()>,
            #[sender(failed)] failed: PhysicalSender<()>,
        ) -> Result<Self, Error> {
            Ok(Self {
                camera: Camera::new(open, clock, ready, failed)?,
                replaced,
                delivered: None,
            })
        }

        #[reaction]
        fn fail(&self, #[trigger(failed)] failed: &()) -> ReactionResult {
            self.camera.fail(failed)
        }

        #[reaction(ready, retry)]
        fn receive(
            &mut self,
            #[read(ready)] ready: Option<&()>,
            #[schedule(retry)] retry: Schedule<()>,
            tag: Tag,
            frame: Out<Frame>,
        ) -> ReactionResult {
            if self.delivered.is_none() {
                self.replaced
                    .recv_timeout(Duration::from_secs(2))
                    .map_err(|_| "camera slot did not advance")?;
            }
            self.delivered = Some(tag);
            self.camera.receive(tag, ready, retry, frame)
        }
    }
}
