//! # Timers in modes
//!
//! Resume a local timer when a reactor returns to a mode.
//!
//! ## How it works
//!
//! The Active mode owns a one-shot timer. The reactor leaves Active before the timer fires.
//! History entry resumes the timer with its remaining delay.
//!
//! ## What to expect
//!
//! The timer fires at 6 ns. It spends 1 ns outside the active mode.

use boomerang::prelude::*;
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
    #[default(Once(5))]
    tick: Once,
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

fn main() -> anyhow::Result<()> {
    let mut app = ApplicationBuilder::immediate("modal_timers")?;
    app.component::<Example>("main", Entry::History)?;
    Runner::from_cli()
        .with_timeout(Duration::from_nanos(10))
        .dispatch(app.finish()?, |run| {
            println!(
                "Timer tags: {:?}",
                run.state::<Example>("main").unwrap().seen
            );
            Ok(())
        })
}
