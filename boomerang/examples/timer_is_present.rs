// Ported from <https://github.com/lf-lang/lingua-franca/blob/master/test/Cpp/src/TimerIsPresent.lf>
use boomerang::prelude::*;
use boomerang_util::runner::Runner;
use core::time::Duration;

#[derive(Resources)]
struct Timers {
    #[default(Timer::every(Duration::from_millis(50)))]
    t1: Timer,
    #[default(Timer::after_every(Duration::from_millis(33), Duration::from_millis(33)))]
    t2: Timer,
}

#[derive(Default, Reactor)]
#[reactor(resources = Timers)]
struct Main {
    ticks: [u64; 2],
    started: bool,
    shutdown: Option<(Duration, bool, bool)>,
}

#[reactions]
impl Main {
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

fn build() -> anyhow::Result<ConfiguredTopology> {
    let mut app = ApplicationBuilder::immediate("timer_is_present")?;
    app.component::<Main>("main", ())?;
    app.finish()
}

fn main() -> anyhow::Result<()> {
    Runner::from_cli()
        .with_timeout(Duration::from_secs(1))
        .dispatch(build()?, |run| {
            println!(
                "Timer counts: {:?}",
                run.state::<Main>("main").unwrap().ticks
            );
            Ok(())
        })
}
