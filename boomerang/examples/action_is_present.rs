// Check action presence at startup and after a one-nanosecond delay.
use boomerang::prelude::*;
use boomerang_util::runner::Runner;
use core::time::Duration;

#[derive(Resources, Default)]
struct Actions {
    a: Logical<()>,
}

#[derive(Default, Reactor)]
#[reactor(resources = Actions)]
struct ActionIsPresent {
    success: bool,
    stopped: bool,
}

#[reactions]
impl ActionIsPresent {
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

fn build() -> anyhow::Result<ConfiguredTopology> {
    let mut app = ApplicationBuilder::immediate("action_is_present")?;
    app.component::<ActionIsPresent>("main", ())?;
    app.finish()
}

fn main() -> anyhow::Result<()> {
    Runner::from_cli().dispatch(build()?, |run| {
        println!(
            "Action observed: {:?}",
            run.state::<ActionIsPresent>("main").unwrap().success
        );
        Ok(())
    })
}
