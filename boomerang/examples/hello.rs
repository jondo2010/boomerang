//! # Timers and actions
//!
//! Schedule a logical action 200 ms after each timer tick.
//!
//! ## How it works
//!
//! Each of the three timers first fires at 1 s and repeats every 2 s.
//! The corresponding actions arrive at 1.2 s, 3.2 s and subsequent 2 s intervals.
//!
//! ## What to expect
//!
//! Each instance prints its timer tag at 1, 3, 5, 7 and 9 seconds. The order within a tag can
//! vary.

// Check logical action delay in three instances, including one nested child.
use boomerang::prelude::*;
use boomerang_util::runner::Runner;
use std::time::Duration;

#[derive(Resources)]
struct Timing {
    #[default(Timer::after_every(Duration::from_secs(1), Duration::from_secs(2)))]
    t: Timer,
    a: Logical<()>,
}

#[derive(Reactor)]
#[reactor(resources = Timing, config = (Duration, String))]
struct Hello {
    message: String,
    previous_time: Duration,
    count: usize,
}

#[reactions]
impl Hello {
    #[init]
    fn new((_period, message): (Duration, String)) -> Self {
        Self {
            message,
            previous_time: Duration::ZERO,
            count: 0,
        }
    }
    #[reaction(t)]
    fn tick(&mut self, tag: Tag, mut a: Schedule<()>) -> ReactionResult {
        assert_eq!(
            tag,
            Tag::new(Duration::from_secs(1 + self.count as u64 * 2), 0)
        );
        self.previous_time = tag.offset();
        println!("{} Current time is {:?}", self.message, tag);
        a.after(200_000_000, ())?;
        Ok(())
    }
    #[reaction(a)]
    fn observe(&mut self, tag: Tag) {
        self.count += 1;
        assert_eq!(
            tag,
            Tag::new(self.previous_time + Duration::from_millis(200), 0)
        );
    }
}

#[derive(Resources)]
struct Inner {
    hello: Child<Hello>,
}

struct Inside;
impl Reactor for Inside {
    type Interface = ();
    type Config = String;
    type Resources = Inner;
    fn configure(message: &String) -> Result<Inner, Error> {
        Ok(Inner {
            hello: Child::new((Duration::from_secs(1), message.clone()))?,
        })
    }
}

#[reactions]
impl Inside {
    #[init]
    fn new(_: String) -> Self {
        Self
    }
}

#[derive(Resources)]
struct Children {
    first: Child<Hello>,
    second: Child<Hello>,
    inside: Child<Inside>,
}

#[derive(Default)]
struct Main;
fn first() -> (Duration, String) {
    (Duration::from_secs(4), "Hello from first.".into())
}
fn second() -> (Duration, String) {
    (Duration::from_secs(2), "Hello from second.".into())
}

const THIRD: &str = "Hello from composite.";
impl Reactor for Main {
    type Interface = ();
    type Config = ();
    type Resources = Children;
    fn configure(_: &()) -> Result<Children, Error> {
        Ok(Children {
            first: Child::new(first())?,
            second: Child::new(second())?,
            inside: Child::new(THIRD.into())?,
        })
    }
}

#[reactions]
impl Main {}

fn main() -> anyhow::Result<()> {
    let mut app = ApplicationBuilder::immediate("hello")?;
    app.component::<Main>("main", ())?;
    Runner::from_cli()
        .with_timeout(Duration::from_secs(10))
        .dispatch(app.finish()?, |run| {
            println!("Application stopped with {:?}", run.terminal);
            Ok(())
        })
}
