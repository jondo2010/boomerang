// Observe the order of mode-specific and shared reactions.
use boomerang::prelude::*;
use boomerang_util::runner::Runner;

#[derive(Default)]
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

#[derive(Resources)]
struct Local {
    #[default(Timer::every(core::time::Duration::from_millis(100)))]
    t: Timer,
    modes: Modes<State>,
}

#[derive(Reactor)]
#[reactor(resources = Local)]
struct MixedReactions {
    x: i32,
    #[default(true)]
    first: bool,
}

#[reactions]
impl MixedReactions {
    #[reaction(t)]
    fn one(&mut self) {
        self.x = self.x * 10 + 1;
    }
    #[reaction(t)]
    fn two(&mut self) {
        self.x = self.x * 10 + 2;
    }
    #[mode(State::A)]
    #[reaction(t)]
    fn three(&mut self, #[reset(State::B)] next: Transition) -> ReactionResult {
        self.x = self.x * 10 + 3;
        next.request()
    }
    #[reaction(t)]
    fn four(&mut self) {
        self.x = self.x * 10 + 4;
    }
    #[mode(State::B)]
    #[reaction(t)]
    fn five(&mut self) {
        self.x = self.x * 10 + 5;
    }
    #[reaction(t)]
    fn check(&mut self, stop: Stop) -> ReactionResult {
        if self.first {
            assert_eq!(self.x, 1234, "Wrong reaction order on first tick");
            self.first = false;
            Ok(())
        } else {
            assert_eq!(self.x, 12341245, "Wrong reaction order on second tick");
            stop.request()
        }
    }
}

fn build() -> anyhow::Result<ConfiguredTopology> {
    let mut app = ApplicationBuilder::immediate("mixed_reactions")?;
    app.component::<MixedReactions>("main", ())?;
    app.finish()
}

fn main() -> anyhow::Result<()> {
    Runner::from_cli()
        .with_timeout(core::time::Duration::from_millis(250))
        .dispatch(build()?, |run| {
            println!(
                "Reaction order: {:?}",
                run.state::<MixedReactions>("main").unwrap().x
            );
            Ok(())
        })
}
