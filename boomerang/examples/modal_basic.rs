// Two pulses activate different modes at successive logical times.
use boomerang::prelude::*;
use boomerang::runtime::Run;
use boomerang_util::runner::Runner;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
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

#[derive(Default, Resources)]
struct Local {
    modes: Modes<State>,
    pulse: Logical<()>,
}

#[derive(Reactor)]
#[reactor(resources = Local)]
struct ModalBasic {
    trace: Vec<(State, Tag)>,
    stopped: bool,
}

#[reactions]
impl ModalBasic {
    #[init]
    fn new(_: ()) -> Self {
        Self {
            trace: Vec::new(),
            stopped: false,
        }
    }

    #[reaction(startup)]
    fn start(&self, mut pulse: Schedule<()>) -> ReactionResult {
        pulse.after(1, ())?;
        pulse.after(2, ())?;
        Ok(())
    }

    #[mode(State::A)]
    #[reaction(pulse)]
    fn mode_a(&mut self, tag: Tag, #[reset(State::B)] next: Transition) -> ReactionResult {
        self.trace.push((State::A, tag));
        next.request()
    }

    #[mode(State::B)]
    #[reaction(pulse)]
    fn mode_b(
        &mut self,
        tag: Tag,
        #[reset(State::A)] next: Transition,
        stop: Stop,
    ) -> ReactionResult {
        self.trace.push((State::B, tag));
        next.request()?;
        stop.request()
    }

    #[reaction(shutdown)]
    fn shutdown(&mut self) {
        assert!(!self.stopped);
        self.stopped = true;
    }
}

fn execute(runner: Runner) -> anyhow::Result<Run> {
    let mut app = TopologyBuilder::new("modal_basic")?;
    app.component::<ModalBasic>("main", ())?;
    runner.run(app.finish()?)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli())?;
    println!(
        "Mode changes: {:?}",
        run.state::<ModalBasic>("main").unwrap().trace
    );
    Ok(())
}
