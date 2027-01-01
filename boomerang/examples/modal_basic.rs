//! # Modal reactors
//!
//! Switch the active mode with two successive pulses.
//!
//! ## How it works
//!
//! Mode A handles the first pulse and requests a transition to B. Mode B handles the second
//! pulse and requests shutdown.
//!
//! ## What to expect
//!
//! The trace records mode A at 1 ns and mode B at 2 ns.

// Two pulses activate different modes at successive logical times.
use boomerang::prelude::*;
use boomerang_util::runner::Runner;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum State {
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
pub(crate) struct Local {
    modes: Modes<State>,
    pulse: Logical<()>,
}

#[derive(Default, Reactor)]
#[reactor(resources = Local)]
pub(crate) struct ModalBasic {
    pub(crate) trace: Vec<(State, Tag)>,
    pub(crate) stopped: bool,
}

#[reactions]
impl ModalBasic {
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

pub(crate) fn build() -> anyhow::Result<ConfiguredTopology> {
    let mut app = ApplicationBuilder::immediate("modal_basic")?;
    app.component::<ModalBasic>("main", ())?;
    app.finish()
}

fn main() -> anyhow::Result<()> {
    Runner::from_cli().dispatch(build()?, |run| {
        println!(
            "Mode changes: {:?}",
            run.state::<ModalBasic>("main").unwrap().trace
        );
        Ok(())
    })
}
