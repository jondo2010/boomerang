// Events are scheduled with increasing additional delays of 0, 100, 300, 600 msec on a logical action with a minimum delay of 100 msec.
//
// The use of the logical action ensures the elapsed time jumps exactly from 0 to 100, 300, 600, and 1000 msec.
//
// Ported from https://github.com/lf-lang/lingua-franca/blob/master/test/C/src/SlowingClock.lf
use boomerang::prelude::*;
use boomerang::runtime::Run;
use boomerang_util::runner::Runner;
use std::time::Duration;

const STEP: u64 = 100_000_000;
#[derive(Resources)]
struct Events {
    a: Logical<()>,
}

impl Default for Events {
    fn default() -> Self {
        Self {
            a: Logical::new(STEP),
        }
    }
}

#[derive(Reactor)]
#[reactor(resources = Events)]
struct SlowingClock {
    interval: u64,
    expected: u64,
}

#[reactions]
impl SlowingClock {
    #[init]
    fn new(_: ()) -> Self {
        Self {
            interval: STEP,
            expected: STEP,
        }
    }
    #[reaction(startup)]
    fn start(&self, mut a: Schedule<()>) -> ReactionResult {
        a.now(())?;
        Ok(())
    }
    #[reaction(a)]
    fn tick(&mut self, tag: Tag, #[schedule(a)] mut next: Schedule<()>) -> ReactionResult {
        assert_eq!(tag.offset(), Duration::from_nanos(self.expected));
        next.after(self.interval, ())?;
        self.expected += STEP + self.interval;
        self.interval += STEP;
        Ok(())
    }
    #[reaction(shutdown)]
    fn report(&self) {
        println!("Next logical offset: {} ns", self.expected);
    }
}

fn execute(runner: Runner) -> anyhow::Result<Run> {
    let mut app = TopologyBuilder::new("slowing_clock")?;
    app.component::<SlowingClock>("main", ())?;
    runner
        .with_timeout(Duration::from_secs(1))
        .run(app.finish()?)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli())?;
    println!("Application stopped with {:?}", run.terminal);
    Ok(())
}
