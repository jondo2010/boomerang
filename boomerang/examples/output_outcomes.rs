// Direct effects report their outcome for each invocation.
use boomerang::prelude::*;
use boomerang::runtime::Run;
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
    #[effect(Application)]
    #[reaction(startup)]
    fn apply(&self) -> DirectOutcome {
        self.0.lock().unwrap().push("apply");
        DirectOutcome::Committed
    }
    #[effect(Application)]
    #[reaction(shutdown)]
    fn stop(&self) -> DirectOutcome {
        self.0.lock().unwrap().push("stop");
        DirectOutcome::Unchanged
    }
}

fn execute(runner: Runner, left: Calls, right: Calls) -> anyhow::Result<Run> {
    let mut app = TopologyBuilder::new("pair")?;
    app.component::<Driver>("left", left)?;
    app.component::<Driver>("right", right)?;
    runner.run(app.finish()?)
}

fn main() -> anyhow::Result<()> {
    let left = Calls::default();
    let right = Calls::default();
    execute(Runner::from_cli(), left.clone(), right.clone())?;
    println!(
        "Left {:?}, right {:?}",
        left.lock().unwrap(),
        right.lock().unwrap()
    );
    Ok(())
}
