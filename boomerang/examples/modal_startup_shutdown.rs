use boomerang::prelude::*;
use boomerang::runtime::Run;
use boomerang_util::runner::Runner;

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Active,
    Unreachable,
}

impl Mode for State {
    fn name(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Active => "active",
            Self::Unreachable => "unreachable",
        }
    }
}

#[derive(Resources, Default)]
struct Local {
    modes: Modes<State>,
    enter: Logical<()>,
    leave: Logical<()>,
    enter_again: Logical<()>,
    done: Logical<()>,
}

#[derive(Reactor)]
#[reactor(resources = Local, config = bool)]
struct Lifecycle {
    timeout: bool,
    starts: u32,
    stops: u32,
    entries: u32,
}

#[reactions]
impl Lifecycle {
    #[init]
    fn new(timeout: bool) -> Self {
        Self {
            timeout,
            starts: 0,
            stops: 0,
            entries: 0,
        }
    }
    #[reaction(startup)]
    fn begin(&self, #[schedule(enter)] mut enter: Schedule<()>) -> ReactionResult {
        enter.after(1, ())?;
        Ok(())
    }

    #[mode(State::Idle)]
    #[reaction(enter)]
    fn activate(&mut self, #[reset(State::Active)] next: Transition) -> ReactionResult {
        self.entries += 1;
        next.request()
    }

    #[mode(State::Idle)]
    #[reaction(enter_again)]
    fn reactivate(
        &mut self,
        #[reset(State::Active)] next: Transition,
        #[schedule(done)] mut done: Schedule<()>,
    ) -> ReactionResult {
        self.entries += 1;
        next.request()?;
        done.after(1, ())?;
        Ok(())
    }

    #[mode(State::Active)]
    #[reaction(startup)]
    fn start(&mut self, tag: Tag, #[schedule(leave)] mut leave: Schedule<()>) -> ReactionResult {
        assert_eq!(tag.microstep(), 1);
        self.starts += 1;
        leave.after(1, ())?;
        Ok(())
    }

    #[mode(State::Active)]
    #[reaction(leave)]
    fn deactivate(
        &self,
        #[reset(State::Idle)] next: Transition,
        #[schedule(enter_again)] mut again: Schedule<()>,
    ) -> ReactionResult {
        next.request()?;
        if !self.timeout {
            again.after(1, ())?;
        }
        Ok(())
    }

    #[mode(State::Active)]
    #[reaction(done)]
    fn finish(&self, #[reset(State::Idle)] next: Transition, stop: Stop) -> ReactionResult {
        next.request()?;
        stop.request()
    }

    #[mode(State::Active)]
    #[reaction(shutdown)]
    fn end(&mut self) {
        self.stops += 1;
    }
    #[mode(State::Unreachable)]
    #[reaction(startup)]
    fn unexpected_start(&self) {
        panic!("unreachable startup");
    }
    #[mode(State::Unreachable)]
    #[reaction(shutdown)]
    fn unexpected_end(&self) {
        panic!("unreachable shutdown");
    }
}

fn execute(runner: Runner, timeout: bool) -> anyhow::Result<Run> {
    let mut app = TopologyBuilder::new("lifecycle")?;
    app.component::<Lifecycle>("main", timeout)?;
    if timeout {
        runner.with_timeout(std::time::Duration::from_nanos(5))
    } else {
        runner
    }
    .run(app.finish()?)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli(), false)?;
    println!(
        "Mode entries: {:?}",
        run.state::<Lifecycle>("main").unwrap().entries
    );
    Ok(())
}
