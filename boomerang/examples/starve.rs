use boomerang::prelude::*;
use boomerang_util::runner::Runner;
use std::time::Duration;

#[derive(Resources)]
struct Events {
    #[default(Once(1_000_000_000))]
    t: Once,
    after_shutdown: Logical<()>,
}

#[derive(Default, Reactor)]
#[reactor(resources = Events)]
struct Main(u8, Option<Tag>);
#[reactions]
impl Main {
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

fn build() -> anyhow::Result<ConfiguredTopology> {
    let mut app = ApplicationBuilder::immediate("starve")?;
    app.component::<Main>("main", ())?;
    app.finish()
}

fn main() -> anyhow::Result<()> {
    Runner::from_cli().dispatch(build()?, |run| {
        println!("Application stopped with {:?}", run.terminal);
        Ok(())
    })
}
