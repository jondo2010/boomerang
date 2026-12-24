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

#[derive(Reactor)]
struct InactiveChild;
#[reactions]
impl InactiveChild {
    #[init]
    fn new(_: ()) -> Self {
        Self
    }
    #[reaction(startup)]
    fn start(&self) {
        panic!("Inactive child started");
    }
}

#[derive(Resources)]
struct Local {
    modes: Modes<State>,
    #[mode(State::Active)]
    inactive_child: Child<InactiveChild>,
}

struct Parent(bool);
impl Reactor for Parent {
    type Interface = ();
    type Resources = Local;
    type Config = ();
    fn configure(_: &()) -> Result<Local, Error> {
        Ok(Local {
            modes: Default::default(),
            inactive_child: Child::new(())?,
        })
    }
}

#[reactions]
impl Parent {
    #[init]
    fn new(_: ()) -> Self {
        Self(false)
    }
    #[reaction(startup)]
    fn start(&mut self, stop: Stop) -> ReactionResult {
        self.0 = true;
        stop.request()
    }
}

fn execute(runner: Runner) -> anyhow::Result<Run> {
    let mut app = TopologyBuilder::new("modal_nested_reactions")?;
    app.component::<Parent>("main", ())?;
    runner.run(app.finish()?)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli())?;
    println!(
        "Parent activated: {:?}",
        run.state::<Parent>("main").unwrap().0
    );
    Ok(())
}
