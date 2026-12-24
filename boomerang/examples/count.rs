use boomerang::prelude::*;
use boomerang::runtime::Run;
use boomerang_util::runner::Runner;
use core::time::Duration;

trait CountData:
    PortPayload
    + Send
    + Sync
    + Default
    + std::fmt::Debug
    + Copy
    + std::ops::AddAssign<i32>
    + PartialEq<i32>
    + 'static
{
}

impl CountData for i32 {}
#[derive(Interface, Default)]
struct CountPorts<T: CountData> {
    c: Output<T>,
}

#[derive(Resources)]
struct Clock {
    t: Timer,
}

impl Default for Clock {
    fn default() -> Self {
        Self {
            t: Timer::periodic(1_000_000_000),
        }
    }
}

#[derive(Reactor)]
#[reactor(interface = CountPorts<T>, resources = Clock)]
struct Count<T: CountData> {
    count: T,
    at_shutdown: Option<(Duration, T)>,
}

#[reactions]
impl<T: CountData> Count<T> {
    #[init]
    fn new(_: ()) -> Self {
        Self {
            count: T::default(),
            at_shutdown: None,
        }
    }
    #[reaction(t)]
    fn increment(&mut self, mut c: Out<T>, tag: Tag) -> ReactionResult {
        assert_eq!(tag.microstep(), 0);
        assert_eq!(tag.offset().subsec_nanos(), 0);
        assert_eq!(self.count, tag.offset().as_secs() as i32);
        self.count += 1;
        c.set(self.count)
    }
    #[reaction(shutdown)]
    fn check(&mut self, tag: Tag) {
        assert!(self.at_shutdown.is_none());
        self.at_shutdown = Some((tag.offset(), self.count));
    }
}

fn execute(runner: Runner) -> anyhow::Result<Run> {
    let mut app = TopologyBuilder::new("count")?;
    app.component::<Count<i32>>("main", ())?;
    runner
        .with_timeout(Duration::from_secs(3))
        .run(app.finish()?)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli())?;
    println!(
        "Final count: {}",
        run.state::<Count<i32>>("main").unwrap().count
    );
    Ok(())
}
