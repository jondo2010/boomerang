use boomerang::prelude::*;
use boomerang::runtime::Run;
use boomerang_util::runner::Runner;
use std::time::Duration;

#[derive(Default)]
enum State {
    #[default]
    Active,
    Inactive,
}

impl Mode for State {
    fn name(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Inactive => "inactive",
        }
    }
}

#[derive(Resources)]
struct Local {
    modes: Modes<State>,
    pulse: Logical<()>,
    #[mode(State::Active)]
    tick: Once,
}

impl Default for Local {
    fn default() -> Self {
        Self {
            modes: Default::default(),
            pulse: Default::default(),
            tick: Once(5),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Entry {
    History,
    Reset,
}

#[derive(Reactor)]
#[reactor(resources = Local, config = Entry)]
struct Example {
    entry: Entry,
    left: bool,
    returned: bool,
    seen: Vec<Tag>,
}

#[reactions]
impl Example {
    #[init]
    fn new(entry: Entry) -> Self {
        Self {
            entry,
            left: false,
            returned: false,
            seen: vec![],
        }
    }
    #[reaction(startup)]
    fn begin(&self, mut pulse: Schedule<()>) -> ReactionResult {
        pulse.after(1, ())?;
        pulse.after(2, ())?;
        Ok(())
    }
    #[mode(State::Active)]
    #[reaction(pulse)]
    fn leave(&mut self, #[reset(State::Inactive)] next: Transition) -> ReactionResult {
        assert!(!self.left);
        self.left = true;

        next.request()
    }
    #[mode(State::Inactive)]
    #[reaction(pulse)]
    fn resume(&mut self, #[history(State::Active)] next: Transition) -> ReactionResult {
        if self.entry != Entry::Reset {
            self.returned = true;
            next.request()?;
        }
        Ok(())
    }
    #[mode(State::Inactive)]
    #[reaction(pulse)]
    fn restart(&mut self, #[reset(State::Active)] next: Transition) -> ReactionResult {
        if self.entry == Entry::Reset {
            self.returned = true;
            next.request()?;
        }
        Ok(())
    }
    #[mode(State::Active)]
    #[reaction(tick)]
    fn tick(&mut self, tag: Tag) {
        self.seen.push(tag);
    }
}

fn execute(runner: Runner, entry: Entry, timeout: u64) -> anyhow::Result<Run> {
    let mut app = TopologyBuilder::new("modal_timers")?;
    app.component::<Example>("main", entry)?;
    runner
        .with_timeout(Duration::from_nanos(timeout))
        .run(app.finish()?)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli(), Entry::History, 10)?;
    println!(
        "Timer tags: {:?}",
        run.state::<Example>("main").unwrap().seen
    );
    Ok(())
}
