// Check action presence at startup and after a one-nanosecond delay.
use boomerang::prelude::*;
use boomerang::runtime::Run;
use boomerang_util::runner::Runner;
use core::time::Duration;

#[derive(Resources, Default)]
struct Actions {
    a: Logical<()>,
}

#[derive(Reactor)]
#[reactor(resources = Actions)]
struct ActionIsPresent {
    success: bool,
    stopped: bool,
}

#[reactions]
impl ActionIsPresent {
    #[init]
    fn new(_: ()) -> Self {
        Self {
            success: false,
            stopped: false,
        }
    }
    #[reaction(startup, a)]
    fn greet(
        &mut self,
        #[read(a)] present: Presence,
        #[schedule(a)] mut next: Schedule<()>,
        tag: Tag,
    ) -> ReactionResult {
        assert!(!self.success);
        if present.0 {
            assert_eq!(tag, Tag::new(Duration::from_nanos(1), 0));
            self.success = true;
        } else {
            assert_eq!(tag, Tag::ZERO);
            next.after(1, ())?;
        }
        Ok(())
    }
    #[reaction(shutdown)]
    fn check(&mut self) {
        assert!(!self.stopped);
        self.stopped = true;
    }
}

fn execute(runner: Runner) -> anyhow::Result<Run> {
    let mut app = TopologyBuilder::new("action_is_present")?;
    app.component::<ActionIsPresent>("main", ())?;
    runner.run(app.finish()?)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli())?;
    println!(
        "Action observed: {:?}",
        run.state::<ActionIsPresent>("main").unwrap().success
    );
    Ok(())
}
