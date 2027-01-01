// Direct effects report their outcome for each invocation.
use boomerang::prelude::*;
use boomerang_util::runner::Runner;
use std::sync::{Arc, Mutex};

type Calls = Arc<Mutex<Vec<&'static str>>>;
#[derive(Reactor)]
#[reactor(config = Calls)]
struct Driver(Calls);
#[reactions]
impl Driver {
    #[init]
    fn new(calls: Calls) -> Self {
        Self(calls)
    }
    #[effect]
    #[reaction(startup)]
    fn apply(&self) -> DirectOutcome {
        self.0.lock().unwrap().push("apply");
        DirectOutcome::Committed
    }
    #[effect]
    #[reaction(shutdown)]
    fn stop(&self) -> DirectOutcome {
        self.0.lock().unwrap().push("stop");
        DirectOutcome::Unchanged
    }
}

fn build(left: Calls, right: Calls) -> anyhow::Result<ConfiguredTopology> {
    let mut app = ApplicationBuilder::immediate("pair")?;
    app.component::<Driver>("left", left)?;
    app.component::<Driver>("right", right)?;
    app.finish()
}

fn main() -> anyhow::Result<()> {
    let left = Calls::default();
    let right = Calls::default();
    Runner::from_cli().dispatch(build(left.clone(), right.clone())?, |_| {
        println!(
            "Left {:?}, right {:?}",
            left.lock().unwrap(),
            right.lock().unwrap()
        );
        Ok(())
    })
}
