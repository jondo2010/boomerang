// The physical action adds a minimum delay of 100 ms to each request.
// The first two ticks have logical offsets of 100 ms and 400 ms.
// The host can execute a tick later than its logical release.
// Adapted from the Lingua Franca C example.
// Original author: Maiko Brants, TU Dresden.
use boomerang::prelude::*;
use boomerang::runtime::Run;
use boomerang_util::runner::Runner;

use std::time::Duration;

const STEP: u64 = 100_000_000;
#[derive(Resources)]
struct Events {
    a: Physical<()>,
}

impl Default for Events {
    fn default() -> Self {
        Self {
            a: Physical::new(STEP),
        }
    }
}

#[derive(Reactor)]
#[reactor(resources = Events)]
struct SlowingClock {
    expected: u64,
    interval: u64,
    previous: Duration,
}

#[reactions]
impl SlowingClock {
    #[init]
    fn new(_: ()) -> Self {
        Self {
            expected: STEP,
            interval: STEP,
            previous: Duration::ZERO,
        }
    }
    #[reaction(startup)]
    fn start(&self, #[schedule(a)] mut next: Schedule<()>) -> ReactionResult {
        next.now(())?;
        Ok(())
    }
    #[reaction(a)]
    fn tick(&mut self, tag: Tag, #[schedule(a)] mut next: Schedule<()>) -> ReactionResult {
        assert!(tag.offset() >= self.previous + Duration::from_nanos(self.expected));
        self.previous = tag.offset();
        self.interval += STEP;
        self.expected = STEP + self.interval;
        next.after(self.interval, ())?;
        Ok(())
    }
    #[reaction(shutdown)]
    fn report(&self) {
        println!("Next minimum delay: {} ns", self.expected);
    }
}

fn execute(runner: Runner) -> anyhow::Result<Run> {
    let mut app = TopologyBuilder::new("slowing_clock_physical")?;
    app.component::<SlowingClock>("main", ())?;
    let graph = app.finish()?;
    runner.with_timeout(Duration::from_millis(1500)).run(graph)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli())?;
    println!("Application stopped with {:?}", run.terminal);
    Ok(())
}
