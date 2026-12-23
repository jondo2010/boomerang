// In this example, events are scheduled with increasing additional delays of 0, 100, 300, 600 msec
// on a physical action with a minimum delay of 100 msec.  The use of the physical action makes the
// elapsed time jumps from 0 to approximately 100 msec, to approximatly 300 msec thereafter,
// drifting away further with each new event. Modeled after the Lingua-Franca C version of this
// test. @author Maiko Brants TU Dresden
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
