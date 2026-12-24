// Each pulse selects one mode. The advance action starts the next cycle step.
use boomerang::prelude::*;
use boomerang::runtime::Run;
use boomerang_util::runner::Runner;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    One,
    Two,
    Three,
}

impl Mode for Phase {
    fn name(self) -> &'static str {
        match self {
            Self::One => "one",
            Self::Two => "two",
            Self::Three => "three",
        }
    }
}

const EXPECTED: [Phase; 6] = [
    Phase::One,
    Phase::Two,
    Phase::Three,
    Phase::One,
    Phase::Two,
    Phase::Three,
];

#[derive(Default, Resources)]
struct Local {
    modes: Modes<Phase>,
    pulse: Logical<()>,
    advance: Logical<()>,
}

#[derive(Default, Reactor)]
#[reactor(resources = Local)]
struct ModalCount3Modes {
    sequence: Vec<Phase>,
    stopped: bool,
}

#[reactions]
impl ModalCount3Modes {
    #[init]
    fn new(_: ()) -> Self {
        Self::default()
    }

    #[reaction(startup)]
    fn start(&self, #[schedule(pulse)] mut pulse: Schedule<()>) -> ReactionResult {
        pulse.after(1, ())?;
        Ok(())
    }

    #[reaction(advance)]
    fn advance(&self, #[schedule(pulse)] mut pulse: Schedule<()>) -> ReactionResult {
        pulse.after(1, ())?;
        Ok(())
    }

    #[mode(Phase::One)]
    #[reaction(pulse)]
    fn one(
        &mut self,
        #[reset(Phase::Two)] next: Transition,
        #[schedule(advance)] mut advance: Schedule<()>,
    ) -> ReactionResult {
        self.sequence.push(Phase::One);
        next.request()?;
        advance.now(())?;
        Ok(())
    }

    #[mode(Phase::Two)]
    #[reaction(pulse)]
    fn two(
        &mut self,
        #[reset(Phase::Three)] next: Transition,
        #[schedule(advance)] mut advance: Schedule<()>,
    ) -> ReactionResult {
        self.sequence.push(Phase::Two);
        next.request()?;
        advance.now(())?;
        Ok(())
    }

    #[mode(Phase::Three)]
    #[reaction(pulse)]
    fn three(
        &mut self,
        #[reset(Phase::One)] next: Transition,
        #[schedule(advance)] mut advance: Schedule<()>,
        stop: Stop,
    ) -> ReactionResult {
        self.sequence.push(Phase::Three);
        if self.sequence.len() == EXPECTED.len() {
            return stop.request();
        }
        next.request()?;
        advance.now(())?;
        Ok(())
    }

    #[reaction(shutdown)]
    fn shutdown(&mut self) {
        assert!(!self.stopped);
        self.stopped = true;
    }
}

fn execute(runner: Runner) -> anyhow::Result<Run> {
    let mut app = TopologyBuilder::new("modal_count_3_modes")?;
    app.component::<ModalCount3Modes>("main", ())?;
    runner.run(app.finish()?)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli())?;
    println!(
        "Modes: {:?}",
        run.state::<ModalCount3Modes>("main").unwrap().sequence
    );
    Ok(())
}
