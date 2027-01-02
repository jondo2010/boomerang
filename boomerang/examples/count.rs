//! # Maintaining state
//!
//! Keep a counter across periodic timer ticks.
//!
//! ## How it works
//!
//! A timer fires at time zero and once per second. The reactor increments its counter on each
//! tick.
//!
//! ## What to expect
//!
//! The tick at 3 s counts toward the result. The program prints `Final count: 4`.

use boomerang::prelude::*;
use boomerang_util::runner::Runner;
use core::time::Duration;

pub(crate) trait CountData:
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
pub(crate) struct CountPorts<T: CountData> {
    c: Output<T>,
}

#[derive(Resources)]
pub(crate) struct Clock {
    #[default(Timer::every(Duration::from_secs(1)))]
    t: Timer,
}

#[derive(Default, Reactor)]
#[reactor(interface = CountPorts<T>, resources = Clock)]
pub(crate) struct Count<T: CountData> {
    pub(crate) count: T,
    pub(crate) at_shutdown: Option<(Duration, T)>,
}

#[reactions]
impl<T: CountData> Count<T> {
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

pub(crate) fn build() -> anyhow::Result<ConfiguredTopology> {
    let mut app = ApplicationBuilder::immediate("count")?;
    app.component::<Count<i32>>("main", ())?;
    app.finish()
}

fn main() -> anyhow::Result<()> {
    Runner::from_cli()
        .with_timeout(Duration::from_secs(3))
        .dispatch(build()?, |run| {
            println!(
                "Final count: {}",
                run.state::<Count<i32>>("main").unwrap().count
            );
            Ok(())
        })
}
