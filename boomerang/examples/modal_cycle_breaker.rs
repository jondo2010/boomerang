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

#[derive(Interface, Default)]
struct Pair {
    left_in: Input<()>,
    left_out: Output<()>,
    right_in: Input<()>,
    right_out: Output<()>,
}

#[derive(Default, Resources)]
struct ModesOnly {
    modes: Modes<State>,
}

#[derive(Reactor)]
#[reactor(interface = Pair, resources = ModesOnly)]
struct Breaker;
#[reactions]
impl Breaker {
    #[init]
    fn new(_: ()) -> Self {
        Self
    }
    #[mode(State::Idle)]
    #[reaction(left_in)]
    fn left(&self, #[write(left_out)] mut out: Out<()>) -> ReactionResult {
        out.set(())
    }
    #[mode(State::Active)]
    #[reaction(right_in)]
    fn right(&self, #[write(right_out)] mut out: Out<()>) -> ReactionResult {
        out.set(())
    }
    #[reaction(startup)]
    fn start(&self, stop: Stop) -> ReactionResult {
        stop.request()
    }
}

fn local_cycle(runner: Runner) -> anyhow::Result<Run> {
    let mut app = TopologyBuilder::new("breaker")?;
    let node = app.component::<Breaker>("main", ())?;
    app.connections([
        connect(&node.ports.left_out, &node.ports.right_in),
        connect(&node.ports.right_out, &node.ports.left_in),
    ])?;
    runner.run(app.finish()?)
}

fn main() -> anyhow::Result<()> {
    let run = local_cycle(Runner::from_cli())?;
    println!("Application stopped with {:?}", run.terminal);
    Ok(())
}
