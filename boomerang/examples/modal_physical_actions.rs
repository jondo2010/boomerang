use boomerang::prelude::*;
use boomerang::runtime::Run;
use boomerang_util::runner::Runner;

use std::time::Duration;

#[derive(Default)]
enum State {
    #[default]
    Active,
    Idle,
}

impl Mode for State {
    fn name(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Idle => "idle",
        }
    }
}

#[derive(Default, Resources)]
struct Events {
    modes: Modes<State>,
    resume: Logical<()>,
    #[mode(State::Active)]
    physical: Physical<()>,
    #[mode(State::Active)]
    leave: Logical<()>,
}

#[derive(Default, Reactor)]
#[reactor(resources = Events)]
struct ModalPhysicalAction {
    left: bool,
    resumed: bool,
    fired: bool,
}

#[reactions]
impl ModalPhysicalAction {
    #[init]
    fn new(_: ()) -> Self {
        Self::default()
    }
    #[reaction(startup)]
    fn start(&self, #[schedule(resume)] mut resume: Schedule<()>) -> ReactionResult {
        resume.after(30_000_000, ())?;
        Ok(())
    }
    #[mode(State::Active)]
    #[reaction(startup)]
    fn activate(
        &self,
        #[schedule(physical)] mut physical: Schedule<()>,
        #[schedule(leave)] mut leave: Schedule<()>,
    ) -> ReactionResult {
        physical.after(20_000_000, ())?;
        leave.after(1, ())?;
        Ok(())
    }
    #[mode(State::Active)]
    #[reaction(leave)]
    fn leave(&mut self, #[reset(State::Idle)] next: Transition) -> ReactionResult {
        self.left = true;
        next.request()
    }
    #[mode(State::Active)]
    #[reaction(physical)]
    fn fire(&mut self) {
        self.fired = true;
    }
    #[mode(State::Idle)]
    #[reaction(resume)]
    fn resume(&mut self, #[history(State::Active)] next: Transition) -> ReactionResult {
        self.resumed = true;
        next.request()
    }
    #[reaction(shutdown)]
    fn check(&self) {
        assert!(!self.fired, "history replayed inactive physical input");
    }
}

fn execute(runner: Runner) -> anyhow::Result<Run> {
    let mut app = TopologyBuilder::new("modal_physical_actions")?;
    app.component::<ModalPhysicalAction>("main", ())?;
    let graph = app.finish()?;
    runner.with_timeout(Duration::from_millis(70)).run(graph)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli())?;
    println!(
        "Inactive action fired: {:?}",
        run.state::<ModalPhysicalAction>("main").unwrap().fired
    );
    Ok(())
}
