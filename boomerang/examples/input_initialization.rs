// Live runners initialize ordinary input before logical startup.
use boomerang::prelude::*;
use boomerang::runtime::Run;
use boomerang_util::runner::Runner;
use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};
#[derive(Resources)]
struct Events {
    sample: Physical<u32>,
}

impl Default for Events {
    fn default() -> Self {
        Self {
            sample: Physical::new(1_000_000),
        }
    }
}

enum Setup {
    Factory(mpsc::SyncSender<u32>, Arc<AtomicUsize>, Instant),
    Supplied(InputState),
}

#[derive(Reactor)]
#[reactor(resources = Events, config = Setup)]
struct InputState {
    started: bool,
    received: Vec<u32>,
}

#[reactions]
impl InputState {
    #[init]
    fn new(setup: Setup) -> Self {
        match setup {
            Setup::Factory(sample, count, start) => {
                count.fetch_add(1, Ordering::SeqCst);
                assert!(Instant::now() >= start);
                sample.try_send(42).unwrap();
                Self {
                    started: false,
                    received: vec![],
                }
            }
            Setup::Supplied(state) => state,
        }
    }
    #[reaction(startup)]
    fn start(&mut self) {
        assert!(!self.started);
        self.started = true;
    }
    #[reaction]
    fn receive(&mut self, #[trigger(sample)] value: &u32, tag: Tag, stop: Stop) -> ReactionResult {
        assert!(self.started);
        assert!(tag.offset() >= Duration::from_millis(1));
        self.received.push(*value);
        stop.request()
    }
}

fn execute(runner: Runner, supplied: bool, count: Arc<AtomicUsize>) -> anyhow::Result<Run> {
    let (sample, initial) = mpsc::sync_channel(1);
    let setup = if supplied {
        Setup::Supplied(InputState {
            started: false,
            received: vec![7],
        })
    } else {
        Setup::Factory(sample, count, Instant::now())
    };
    let mut app = TopologyBuilder::new("input")?;
    app.component::<InputState>("main", setup)?;
    let mut graph = app.finish()?;
    if !supplied {
        graph.initial_input("main", "sample", initial)?;
    }

    let timeout = if supplied {
        Duration::from_millis(2)
    } else {
        Duration::from_secs(1)
    };
    runner.with_timeout(timeout).run(graph)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli(), false, Arc::new(AtomicUsize::new(0)))?;
    println!(
        "Initial samples: {:?}",
        run.state::<InputState>("main").unwrap().received
    );
    Ok(())
}
