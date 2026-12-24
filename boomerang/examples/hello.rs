// Check logical action delay in three instances, including one nested child.
use boomerang::prelude::*;
use boomerang::runtime::Run;
use boomerang_util::runner::Runner;
use std::time::Duration;

#[derive(Resources)]
struct Timing {
    t: Timer,
    a: Logical<()>,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            t: Timer::with_offset(1_000_000_000, 2_000_000_000),
            a: Logical::default(),
        }
    }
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
impl Main {
    #[init]
    fn new(_: ()) -> Self {
        Self
    }
}

fn execute(runner: Runner) -> anyhow::Result<Run> {
    let mut app = TopologyBuilder::new("hello")?;
    app.component::<Main>("main", ())?;
    runner
        .with_timeout(Duration::from_secs(10))
        .run(app.finish()?)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli())?;
    println!("Application stopped with {:?}", run.terminal);
    Ok(())
}
