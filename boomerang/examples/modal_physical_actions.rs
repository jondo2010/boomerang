use boomerang::prelude::*;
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

fn build() -> anyhow::Result<ConfiguredTopology> {
    let mut app = ApplicationBuilder::immediate("modal_physical_actions")?;
    app.component::<ModalPhysicalAction>("main", ())?;
    app.finish()
}

fn main() -> anyhow::Result<()> {
    Runner::from_cli()
        .with_timeout(Duration::from_millis(70))
        .dispatch(build()?, |run| {
            println!(
                "Inactive action fired: {:?}",
                run.state::<ModalPhysicalAction>("main").unwrap().fired
            );
            Ok(())
        })
}
