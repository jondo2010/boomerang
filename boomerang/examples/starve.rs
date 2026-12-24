use boomerang::prelude::*;
use boomerang::runtime::Run;
use boomerang_util::runner::Runner;
use std::time::Duration;

#[derive(Resources)]
struct Events {
    t: Once,
    after_shutdown: Logical<()>,
}

impl Default for Events {
    fn default() -> Self {
        Self {
            t: Once(1_000_000_000),
            after_shutdown: Default::default(),
        }
    }
}

#[derive(Reactor)]
#[reactor(resources = Events)]
struct Main(u8, Option<Tag>);
#[reactions]
impl Main {
    #[init]
    fn new(_: ()) -> Self {
        Self(0, None)
    }
    #[reaction(t)]
    fn tick(&mut self, tag: Tag, #[schedule(after_shutdown)] _next: Schedule<()>) {
        assert_eq!(tag, Tag::new(Duration::from_secs(1), 0));
        self.0 += 1;
    }
    #[reaction(shutdown)]
    fn shutdown(
        &mut self,
        tag: Tag,
        #[schedule(after_shutdown)] mut next: Schedule<()>,
    ) -> ReactionResult {
        self.1 = Some(tag);
        self.0 += 1;
        next.now(())?;
        Ok(())
    }
    #[reaction(after_shutdown)]
    fn late(&self) {
        panic!("Executed a reaction after shutdown");
    }
}

fn execute(runner: Runner) -> anyhow::Result<Run> {
    let mut app = TopologyBuilder::new("starve")?;
    app.component::<Main>("main", ())?;
    runner.run(app.finish()?)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli())?;
    println!("Application stopped with {:?}", run.terminal);
    Ok(())
}
