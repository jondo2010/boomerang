//! The detector uses a worker.
use crate::{
    interfaces::InferencePorts,
    messages::{Detection, Frame, Image, Reply, Settings},
    worker::Worker,
};
use boomerang::prelude::*;
use std::{
    sync::mpsc::{self, Receiver, SyncSender},
    time::Duration,
};

type Job = (Frame, Duration);
pub type DetectorLoop = Box<dyn FnOnce(Receiver<Job>, PhysicalSender<Reply>, Receiver<()>) + Send>;

#[derive(Default, Resources)]
pub struct Replies {
    result: Physical<Reply>,
}

#[derive(Reactor)]
#[reactor(interface = InferencePorts, resources = Replies, config = DetectorLoop)]
pub struct Detector {
    jobs: SyncSender<Job>,
    _worker: Worker,
    delay: Duration,
}

#[reactions]
impl Detector {
    #[init]
    fn new(detect: DetectorLoop, #[sender(result)] reply: PhysicalSender<Reply>) -> Self {
        let (jobs, requests) = mpsc::sync_channel(1);
        let (stop, stopped) = mpsc::channel();
        let worker = Worker::start(move || drop(stop), move || detect(requests, reply, stopped));
        Self {
            jobs,
            _worker: worker,
            delay: Duration::ZERO,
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
                    detections: detections.into(),
                })
                .is_err()
            {
                break;
            }
        }
    })
}
