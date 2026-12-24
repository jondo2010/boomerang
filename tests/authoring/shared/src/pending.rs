//! Compare the pending action cases in boomerang/examples/modal_actions.rs.
use core::time::Duration;
use rx::prelude::*;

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
pub struct Local {
    modes: Modes<State>,
    pulse: Logical<()>,
    #[mode(State::Active)]
    work: Logical<u32>,
    #[mode(State::Active)]
    local_timer: rx::Once,
}
impl Default for Local {
    fn default() -> Self {
        Self {
            modes: Default::default(),
            pulse: Default::default(),
            work: Default::default(),
            local_timer: rx::Once(5),
        }
    }
}

#[derive(Default, Reactor)]
#[reactor(resources=Local, config=bool)]
pub struct Pending {
    history: bool,
    left: bool,
    returned: bool,
    fired: Vec<(Tag, u32)>,
    stopped: bool,
    resets: u32,
    timer: Option<Tag>,
}

#[reactions]
impl Pending {
    #[init]
    fn new(history: bool) -> Self {
        Self {
            history,
            ..Self::default()
        }
    }

    #[reaction(startup)]
    fn start(&self, #[schedule(pulse)] mut pulse: Schedule<()>) -> ReactionResult {
        pulse.after(1, ())?;
        pulse.after(2, ())?;
        // Confirm re-entry even when reset discards all pending work.
        pulse.after(9, ())?;
        Ok(())
    }

    #[mode(State::Active)]
    #[reaction(pulse)]
    fn leave(
        &mut self,
        tag: Tag,
        #[schedule(work)] mut work: Schedule<u32>,
        #[reset(State::Inactive)] next: Transition,
    ) -> ReactionResult {
        if self.left {
            assert_eq!(tag.offset(), Duration::from_nanos(9));
            self.returned = true;
            return Ok(());
        }
        assert_eq!(tag.offset(), Duration::from_nanos(1));
        self.left = true;
        work.after(5, 1)?;
        work.after(5, 2)?;
        next.request()
    }

    #[mode(State::Inactive)]
    #[reaction(pulse)]
    fn resume(&self, #[history(State::Active)] next: Transition) -> ReactionResult {
        if self.history {
            next.request()?;
        }
        Ok(())
    }

    #[mode(State::Inactive)]
    #[reaction(pulse)]
    fn discard(&self, #[reset(State::Active)] next: Transition) -> ReactionResult {
        if !self.history {
            next.request()?;
        }
        Ok(())
    }

    #[mode(State::Active)]
    #[reaction]
    fn fire(&mut self, tag: Tag, #[trigger(work)] value: &u32) {
        self.fired.push((tag, *value));
    }

    #[mode(State::Active)]
    #[reaction(reset)]
    fn reset(&mut self) {
        self.resets += 1;
    }

    #[mode(State::Active)]
    #[reaction(local_timer)]
    fn timer(&mut self, tag: Tag) {
        assert!(self.timer.replace(tag).is_none());
    }

    #[reaction(shutdown)]
    fn shutdown(&mut self, tag: Tag) {
        assert_eq!(tag.offset(), Duration::from_nanos(10));
        self.stopped = true;
    }
}

impl Pending {
    pub fn check(&self, history: bool) {
        assert!(self.left && self.returned && self.stopped);
        assert_eq!(self.resets, u32::from(!history));
        // History resumes four remaining nanoseconds. Reset restarts all five.
        let fire = if history { 6 } else { 7 };
        assert_eq!(self.timer, Some(Tag::new(Duration::from_nanos(fire), 0)));
        if history {
            let at = Duration::from_nanos(7);
            assert_eq!(self.fired, [(Tag::new(at, 0), 1), (Tag::new(at, 1), 2)]);
        } else {
            assert!(self.fired.is_empty(), "{:?}", self.fired);
        }
    }
}
