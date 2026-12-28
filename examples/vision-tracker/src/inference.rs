//! The detector uses a worker. Scripted inference schedules a logical reply.
use crate::{
    controls::Settings,
    messages::{Detection, Frame, Image, Reply},
    synthetic,
    worker::Worker,
};
use boomerang::prelude::*;
use std::{
    sync::mpsc::{self, Receiver, SyncSender},
    time::Duration,
};

type Job = (Frame, Duration);
pub type DetectorLoop = Box<dyn FnOnce(Receiver<Job>, PhysicalSender<Reply>, Receiver<()>) + Send>;

#[derive(Default, Interface)]
pub struct InferencePorts {
    pub settings: Input<Settings>,
    pub request: Input<Frame>,
    pub reply: Output<Reply>,
}

#[derive(Default, Resources)]
pub struct Replies {
    result: Physical<Reply>,
}

/// Both interactive detectors use the same bounded handoff and physical reply.
pub trait Backend: Send + 'static {
    fn into_worker(self) -> DetectorLoop;
}

impl Backend for DetectorLoop {
    fn into_worker(self) -> DetectorLoop {
        self
    }
}

pub struct Synthetic;

impl Backend for Synthetic {
    fn into_worker(self) -> DetectorLoop {
        worker(|image| Ok(synthetic::detect(image)))
    }
}

pub type Detector = ThreadedDetector<DetectorLoop>;
pub type SyntheticDetector = ThreadedDetector<Synthetic>;

#[derive(Reactor)]
#[reactor(interface = InferencePorts, resources = Replies, config = B)]
pub struct ThreadedDetector<B: Backend> {
    jobs: SyncSender<Job>,
    _worker: Worker,
    delay: Duration,
    backend: std::marker::PhantomData<fn() -> B>,
}

#[reactions]
impl<B: Backend> ThreadedDetector<B> {
    #[init]
    fn new(backend: B, #[sender(result)] reply: PhysicalSender<Reply>) -> Self {
        let detect = backend.into_worker();
        let (jobs, requests) = mpsc::sync_channel(1);
        let (stop, stopped) = mpsc::channel();
        let worker = Worker::start(move || drop(stop), move || detect(requests, reply, stopped));
        Self {
            jobs,
            _worker: worker,
            delay: Duration::ZERO,
            backend: std::marker::PhantomData,
        }
    }

    #[reaction]
    fn configure(&mut self, #[trigger(settings)] settings: &Settings) {
        self.delay = settings.delay;
    }

    #[effect]
    #[reaction]
    fn submit(&self, #[trigger(request)] request: &Frame) -> DirectOutcome {
        match self.jobs.try_send((request.clone(), self.delay)) {
            Ok(()) => DirectOutcome::Committed,
            Err(_) => DirectOutcome::Failed,
        }
    }

    #[reaction]
    fn complete(&self, #[trigger(result)] result: &Reply, mut reply: Out<Reply>) -> ReactionResult {
        reply.set(result.clone())
    }
}

#[derive(Default, Resources)]
pub struct SimulatedReplies {
    result: Logical<Reply>,
}

#[derive(Reactor)]
#[reactor(interface = InferencePorts, resources = SimulatedReplies)]
pub struct SimulatedInference {
    delay: Duration,
}

#[reactions]
impl SimulatedInference {
    #[init]
    fn new(_: ()) -> Self {
        Self {
            delay: Duration::ZERO,
        }
    }

    #[reaction]
    fn configure(&mut self, #[trigger(settings)] settings: &Settings) {
        self.delay = settings.delay;
    }

    #[reaction]
    fn submit(
        &self,
        #[trigger(request)] request: &Frame,
        mut result: Schedule<Reply>,
    ) -> ReactionResult {
        let nanos = self
            .delay
            .as_nanos()
            .try_into()
            .map_err(|_| "inference delay exceeds the logical time range")?;
        result.after(
            nanos,
            Reply {
                id: request.id,
                detections: Ok(synthetic::detect(&request.image)),
            },
        )?;
        Ok(())
    }

    #[reaction]
    fn complete(&self, #[trigger(result)] result: &Reply, mut reply: Out<Reply>) -> ReactionResult {
        reply.set(result.clone())
    }
}

pub fn worker(
    mut detect: impl FnMut(&Image) -> anyhow::Result<Vec<Detection>> + Send + 'static,
) -> DetectorLoop {
    Box::new(move |requests, reply, stopped| {
        for (frame, delay) in requests {
            if !matches!(
                stopped.recv_timeout(delay),
                Err(mpsc::RecvTimeoutError::Timeout)
            ) {
                break;
            }
            let detections =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| detect(&frame.image)))
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("model panicked")))
                    .map_err(|error| error.to_string());
            if let Err(error) = &detections {
                eprintln!("Inference failed: {error}");
            }
            if reply
                .send(Reply {
                    id: frame.id,
                    detections,
                })
                .is_err()
            {
                break;
            }
        }
    })
}
