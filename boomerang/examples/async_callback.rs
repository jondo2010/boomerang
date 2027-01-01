//! # Asynchronous callbacks
//!
//! Receive worker replies through a physical action.
//!
//! ## How it works
//!
//! A timer sends requests to a worker thread. Each request produces two replies. A physical
//! action delivers them to the receiver.
//!
//! ## What to expect
//!
//! The receiver requests shutdown after ten pairs of replies. The program prints `Received 20
//! replies`.

// Each timer request delivers two values through a physical action.
use boomerang::prelude::*;
use boomerang::runtime::Run;
use boomerang_util::runner::Runner;
use std::{sync::mpsc, time::Duration};

#[derive(Resources)]
pub(crate) struct Events {
    #[default(Timer::every(Duration::from_millis(200)))]
    tick: Timer,
}

pub(crate) type Requests = mpsc::Sender<u32>;
#[derive(Reactor)]
#[reactor(resources = Events, config = Requests)]
pub(crate) struct AsyncCallback {
    pub(crate) requests: Requests,
    pub(crate) requested: u32,
}

#[reactions]
impl AsyncCallback {
    #[init]
    fn new(requests: Requests) -> Self {
        Self {
            requests,
            requested: 0,
        }
    }

    #[reaction(tick)]
    pub(crate) fn request(&mut self) {
        if self.requested < 10 {
            self.requests.send(self.requested).unwrap();
            self.requested += 1;
        }
    }
}

#[derive(Resources, Default)]
pub(crate) struct Replies {
    reply: Physical<u32>,
}

#[derive(Default, Reactor)]
#[reactor(resources = Replies)]
pub(crate) struct Receiver {
    pub(crate) received: u32,
}

#[reactions]
impl Receiver {
    #[reaction]
    fn callback(&mut self, #[trigger(reply)] value: &u32, tag: Tag, stop: Stop) -> ReactionResult {
        receive(&mut self.received, *value, tag, stop)
    }
}

pub(crate) fn receive(received: &mut u32, value: u32, tag: Tag, stop: Stop) -> ReactionResult {
    assert!(tag.offset() > Duration::from_millis(100 + 200 * (u64::from(*received) / 2)));
    assert_eq!(value, *received);
    *received += 1;
    if *received == 20 {
        stop.request()?;
    }
    Ok(())
}

pub(crate) fn build() -> anyhow::Result<(ConfiguredTopology, mpsc::Receiver<u32>)> {
    let (requests, worker) = mpsc::channel();
    let mut app = ApplicationBuilder::immediate("async_callback")?;
    app.component::<AsyncCallback>("main", requests)?;
    app.component::<Receiver>("receiver", ())?;
    Ok((app.finish()?, worker))
}

pub(crate) fn send_replies(
    runner: Runner,
    compiled: boomerang::CompiledApplication,
    reply: PhysicalSender<u32>,
    worker: mpsc::Receiver<u32>,
) -> anyhow::Result<(Run, Result<(), u32>)> {
    let producer = std::thread::spawn(move || {
        for _ in 0..10 {
            let Ok(request) = worker.recv_timeout(Duration::from_secs(3)) else {
                break;
            };
            std::thread::sleep(Duration::from_millis(100));
            reply.send(request * 2)?;
            reply.send(request * 2 + 1)?;
        }
        Ok::<_, u32>(())
    });

    let result = runner
        .with_timeout(Duration::from_secs(30))
        .run_compiled(compiled);
    // Keep the returned state alive until the late producer observes closure.
    let sent = producer.join().expect("reply thread panicked");
    Ok((result?, sent))
}

fn main() -> anyhow::Result<()> {
    let (mut graph, worker) = build()?;
    let reply = graph.physical_input("receiver", "reply")?;
    Runner::from_cli().dispatch_compiled(graph.compile()?, |runner, compiled| {
        let (run, _) = send_replies(runner, compiled, reply, worker)?;
        println!(
            "Received {} replies",
            run.state::<Receiver>("receiver").unwrap().received
        );
        Ok(())
    })
}
