use boomerang::prelude::*;
use boomerang::runtime::Run;
use boomerang_util::runner::Runner;

#[derive(Default)]
enum State {
    #[default]
    A,
    B,
}

impl Mode for State {
    fn name(self) -> &'static str {
        match self {
            Self::A => "mode_a",
            Self::B => "mode_b",
        }
    }
}

#[derive(Resources, Default)]
struct Local {
    modes: Modes<State>,
    pulse: Logical<()>,
}

#[derive(Reactor)]
#[reactor(resources = Local)]
struct Example([u32; 2]);
#[reactions]
impl Example {
    #[init]
    fn new(_: ()) -> Self {
        Self([0, 0])
    }
    #[reaction(startup)]
    fn start(&self, mut pulse: Schedule<()>) -> ReactionResult {
        pulse.after(1, ())?;
        pulse.after(2, ())?;
        Ok(())
    }
    #[mode(State::A)]
    #[reaction(pulse)]
    fn a(&mut self, #[reset(State::B)] next: Transition) -> ReactionResult {
        self.0[0] += 1;
        next.request()
    }
    #[mode(State::B)]
    #[reaction(pulse)]
    fn b(&mut self, #[reset(State::A)] next: Transition, stop: Stop) -> ReactionResult {
        self.0[1] += 1;
        next.request()?;
        stop.request()
    }
    #[reaction(shutdown)]
    fn report(&self) {
        println!("Activation counts: {:?}", self.0);
    }
}

fn execute(runner: Runner) -> anyhow::Result<Run> {
    let mut app = TopologyBuilder::new("modal_structural_syntax")?;
    app.component::<Example>("main", ())?;
    runner.run(app.finish()?)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli())?;
    println!("Application stopped with {:?}", run.terminal);
    Ok(())
}
