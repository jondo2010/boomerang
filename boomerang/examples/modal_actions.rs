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

#[derive(Resources, Default)]
struct Local {
    modes: Modes<State>,
    pulse: Logical<()>,
    #[mode(State::Active)]
    work: Logical<u32>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Entry {
    History,
    Reset,
    Immediate,
}

#[derive(Reactor)]
#[reactor(resources = Local, config = Entry)]
struct Example {
    entry: Entry,
    left: bool,
    returned: bool,
    seen: Vec<(Tag, u32)>,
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
    fn begin(&self, #[schedule(pulse)] mut pulse: Schedule<()>) -> ReactionResult {
        if self.entry == Entry::Immediate {
            pulse.now(())?;
            pulse.now(())?;
            return Ok(());
        }

        pulse.after(1, ())?;
        pulse.after(2, ())?;
        Ok(())
    }
    #[mode(State::Active)]
    #[reaction(pulse)]
    fn leave(
        &mut self,
        #[schedule(work)] mut work: Schedule<u32>,
        #[reset(State::Inactive)] next: Transition,
    ) -> ReactionResult {
        assert!(!self.left);
        self.left = true;
        if self.entry == Entry::Immediate {
            work.now(1)?;
            work.now(2)?;
        } else {
            work.after(5, 1)?;
        }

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
    #[reaction]
    fn fire(&mut self, tag: Tag, #[trigger(work)] value: &u32) {
        self.seen.push((tag, *value));
    }
}

fn execute(runner: Runner, entry: Entry, timeout: u64) -> anyhow::Result<Run> {
    let mut app = TopologyBuilder::new("modal_actions")?;
    app.component::<Example>("main", entry)?;
    runner
        .with_timeout(Duration::from_nanos(timeout))
        .run(app.finish()?)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli(), Entry::History, 10)?;
    println!(
        "Action deliveries: {:?}",
        run.state::<Example>("main").unwrap().seen
    );
    Ok(())
}
