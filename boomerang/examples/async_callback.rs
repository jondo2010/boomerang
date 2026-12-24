// Each timer request delivers two values through a physical action.
use boomerang::prelude::*;
use boomerang::runtime::Run;
use boomerang_util::runner::Runner;
use std::{sync::mpsc, time::Duration};

#[derive(Resources)]
struct Events {
    tick: Timer,
}

impl Default for Events {
    fn default() -> Self {
        Self {
            tick: Timer::periodic(200_000_000),
        }
    }
}

type Requests = mpsc::Sender<u32>;
#[derive(Reactor)]
#[reactor(resources = Events, config = Requests)]
struct AsyncCallback {
    requests: Requests,
    requested: u32,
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
    fn request(&mut self) {
        if self.requested < 10 {
            self.requests.send(self.requested).unwrap();
            self.requested += 1;
        }
    }
}

#[derive(Resources, Default)]
struct Replies {
    reply: Physical<u32>,
}

#[derive(Reactor)]
#[reactor(resources = Replies)]
struct Receiver {
    received: u32,
}

#[reactions]
impl Receiver {
    #[init]
    fn new(_: ()) -> Self {
        Self { received: 0 }
    }
    #[reaction]
    fn callback(&mut self, #[trigger(reply)] value: &u32, tag: Tag, stop: Stop) -> ReactionResult {
        receive(&mut self.received, *value, tag, stop)
    }
}

fn receive(received: &mut u32, value: u32, tag: Tag, stop: Stop) -> ReactionResult {
    assert!(tag.offset() > Duration::from_millis(100 + 200 * (u64::from(*received) / 2)));
    assert_eq!(value, *received);
    *received += 1;
    if *received == 20 {
        stop.request()?;
    }
    Ok(())
}

fn execute(runner: Runner) -> anyhow::Result<(Run, Result<(), u32>)> {
    let (requests, worker) = mpsc::channel();
    let mut app = TopologyBuilder::new("async_callback")?;
    app.component::<AsyncCallback>("main", requests)?;
    app.component::<Receiver>("receiver", ())?;
    send_replies(runner, app.finish()?, "receiver", worker)
}

fn send_replies(
    runner: Runner,
    mut graph: ConfiguredGraph,
    destination: &str,
    worker: mpsc::Receiver<u32>,
) -> anyhow::Result<(Run, Result<(), u32>)> {
    let reply = graph.physical_input::<u32>(destination, "reply")?;
    let compiled = graph.compile()?;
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
    let (run, _) = execute(Runner::from_cli())?;
    println!(
        "Received {} replies",
        run.state::<Receiver>("receiver").unwrap().received
    );
    Ok(())
}
