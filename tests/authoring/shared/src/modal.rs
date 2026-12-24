//! The third pulse proves that the second reset returns to A.
use core::time::Duration;
use rx::prelude::*;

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
pub struct Local {
    modes: Modes<State>,
    pulse: Logical<()>,
}

#[derive(Reactor)]
#[reactor(resources=Local)]
pub struct ModalBasic {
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
        pulse.after(3, ())?;
        Ok(())
    }

    #[mode(State::A)]
    #[reaction(pulse)]
    fn mode_a(
        &mut self,
        tag: Tag,
        #[reset(State::B)] next: Transition,
        stop: Stop,
    ) -> ReactionResult {
        self.trace.push((State::A, tag));
        if self.trace.len() == 3 {
            stop.request()
        } else {
            next.request()
        }
    }

    #[mode(State::B)]
    #[reaction(pulse)]
    fn mode_b(&mut self, tag: Tag, #[reset(State::A)] next: Transition) -> ReactionResult {
        self.trace.push((State::B, tag));
        next.request()
    }

    #[reaction(shutdown)]
    fn shutdown(&mut self) {
        self.stopped = true;
    }
}

impl ModalBasic {
    pub fn check(&self) {
        assert!(self.stopped);
        assert_eq!(
            self.trace,
            [
                (State::A, Tag::new(Duration::from_nanos(1), 0)),
                (State::B, Tag::new(Duration::from_nanos(2), 0)),
                (State::A, Tag::new(Duration::from_nanos(3), 0)),
            ]
        );
    }
}
