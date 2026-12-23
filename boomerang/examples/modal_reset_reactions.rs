use boomerang::prelude::*;
use boomerang::runtime::Run;
use boomerang_util::runner::Runner;

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Active,
}

impl Mode for State {
    fn name(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Active => "active",
        }
    }
}

#[derive(Resources, Default)]
struct Local {
    modes: Modes<State>,
    pulse: Logical<()>,
}

#[derive(Reactor)]
#[reactor(resources = Local, config = bool)]
struct Reset {
    enter: bool,
    value: i32,
    count: u32,
    checked: bool,
}

#[reactions]
impl Reset {
    #[init]
    fn new(enter: bool) -> Self {
        Self {
            enter,
            value: 42,
            count: 0,
            checked: false,
        }
    }
    #[reaction(startup)]
    fn start(&self, mut pulse: Schedule<()>, stop: Stop) -> ReactionResult {
        if self.enter {
            pulse.after(1, ())?;
        } else {
            stop.request()?;
        }
        Ok(())
    }
    #[mode(State::Idle)]
    #[reaction(pulse)]
    fn enter(&self, #[reset(State::Active)] next: Transition) -> ReactionResult {
        next.request()
    }
    #[mode(State::Idle)]
    #[reaction(reset)]
    fn initial_reset(&mut self) {
        panic!("initial mode received reset");
    }
    #[mode(State::Active)]
    #[reaction(reset)]
    fn reset(&mut self, tag: Tag, stop: Stop) -> ReactionResult {
        assert_eq!(tag.microstep(), 1);
        self.value = 0;
        self.count += 1;
        stop.request()
    }
    #[reaction(shutdown)]
    fn check(&mut self) {
        println!("Reset count: {}, value: {}", self.count, self.value);
        self.checked = true;
    }
}

fn execute(runner: Runner, enter: bool) -> anyhow::Result<Run> {
    let mut app = TopologyBuilder::new("reset")?;
    app.component::<Reset>("main", enter)?;
    runner
        .with_timeout(std::time::Duration::from_nanos(10))
        .run(app.finish()?)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli(), true)?;
    println!("Application stopped with {:?}", run.terminal);
    Ok(())
}
