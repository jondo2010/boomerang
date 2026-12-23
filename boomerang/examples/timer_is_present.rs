// Ported from <https://github.com/lf-lang/lingua-franca/blob/master/test/Cpp/src/TimerIsPresent.lf>
use boomerang::prelude::*;
use boomerang::runtime::Run;
use boomerang_util::runner::Runner;
use core::time::Duration;

#[derive(Resources)]
struct Timers {
    t1: Timer,
    t2: Timer,
}

#[derive(Reactor)]
#[reactor(resources = Timers)]
struct Main {
    ticks: [u64; 2],
    started: bool,
    shutdown: Option<(Duration, bool, bool)>,
}

impl Default for Timers {
    fn default() -> Self {
        Self {
            t1: Timer::periodic(50_000_000),
            t2: Timer::with_offset(33_000_000, 33_000_000),
        }
    }
}

#[reactions]
impl Main {
    #[init]
    fn new(_: ()) -> Self {
        Self {
            ticks: [0; 2],
            started: false,
            shutdown: None,
        }
    }
    #[reaction(startup)]
    fn startup_check(&mut self, #[read(t1)] a: Presence, #[read(t2)] b: Presence, tag: Tag) {
        assert_eq!(tag, Tag::ZERO);
        assert!(a.0 && !b.0);
        self.started = true;
    }
    #[reaction(t1, t2)]
    fn tick(&mut self, #[read(t1)] a: Presence, #[read(t2)] b: Presence, tag: Tag) {
        if a.0 {
            assert_eq!(tag.offset(), Duration::from_millis(self.ticks[0] * 50));
            self.ticks[0] += 1;
        }
        if b.0 {
            assert_eq!(
                tag.offset(),
                Duration::from_millis((self.ticks[1] + 1) * 33)
            );
            self.ticks[1] += 1;
        }
    }
    #[reaction(shutdown)]
    fn shutdown_check(&mut self, #[read(t1)] a: Presence, #[read(t2)] b: Presence, tag: Tag) {
        assert!(self.shutdown.is_none());
        self.shutdown = Some((tag.offset(), a.0, b.0));
    }
}

fn execute(runner: Runner) -> anyhow::Result<Run> {
    let mut app = TopologyBuilder::new("timer_is_present")?;
    app.component::<Main>("main", ())?;
    runner
        .with_timeout(Duration::from_secs(1))
        .run(app.finish()?)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli())?;
    println!(
        "Timer counts: {:?}",
        run.state::<Main>("main").unwrap().ticks
    );
    Ok(())
}
