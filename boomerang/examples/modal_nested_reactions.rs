use boomerang::prelude::*;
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

#[derive(Default, Reactor)]
struct InactiveChild;
#[reactions]
impl InactiveChild {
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

#[derive(Default)]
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
    #[reaction(startup)]
    fn start(&mut self, stop: Stop) -> ReactionResult {
        self.0 = true;
        stop.request()
    }
}

fn build() -> anyhow::Result<ConfiguredTopology> {
    let mut app = ApplicationBuilder::immediate("modal_nested_reactions")?;
    app.component::<Parent>("main", ())?;
    app.finish()
}

fn main() -> anyhow::Result<()> {
    Runner::from_cli().dispatch(build()?, |run| {
        println!(
            "Parent activated: {:?}",
            run.state::<Parent>("main").unwrap().0
        );
        Ok(())
    })
}
