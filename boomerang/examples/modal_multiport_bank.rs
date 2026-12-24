use boomerang::prelude::*;
use boomerang::runtime::Run;
use boomerang_util::runner::Runner;

#[derive(Default)]
enum State {
    #[default]
    Active,
    Idle,
}

impl Mode for State {
    fn name(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Active => "active",
        }
    }
}

const WIDTH: usize = 4;
#[derive(Interface, Default)]
struct Ports {
    input: [Input<i32>; WIDTH],
    output: Output<i32>,
}

#[derive(Reactor)]
#[reactor(interface = Ports, config = usize)]
struct Node {
    index: usize,
    received: bool,
}

#[reactions]
impl Node {
    #[init]
    fn new(index: usize) -> Self {
        Self {
            index,
            received: false,
        }
    }
    #[reaction(startup)]
    fn send(&self, #[write(output)] mut output: Out<i32>) -> ReactionResult {
        output.set(self.index as i32)
    }
    #[reaction]
    fn receive(&mut self, #[trigger(input)] input: Inputs<i32>) {
        assert!(!self.received);
        let values = input
            .enumerate_present()
            .map(|(i, v)| (i, *v))
            .collect::<Vec<_>>();
        assert_eq!(values.len(), WIDTH);
        for (i, v) in values {
            assert_eq!(v, i as i32);
        }
        self.received = true;
    }
    #[reaction(shutdown)]
    fn report(&self) {
        println!("Node {} received input: {}", self.index, self.received);
    }
}

#[derive(Resources)]
struct Local {
    modes: Modes<State>,
    #[mode(State::Active)]
    node0: Child<Node>,
    #[mode(State::Active)]
    node1: Child<Node>,
    #[mode(State::Active)]
    node2: Child<Node>,
    #[mode(State::Active)]
    node3: Child<Node>,
}

struct Parent;
impl Reactor for Parent {
    type Interface = ();
    type Resources = Local;
    type Config = ();
    fn configure(_: &()) -> Result<Local, Error> {
        Ok(Local {
            modes: Default::default(),
            node0: Child::new(0)?,
            node1: Child::new(1)?,
            node2: Child::new(2)?,
            node3: Child::new(3)?,
        })
    }
}

#[reactions]
impl Parent {
    #[init]
    fn new(_: ()) -> Self {
        Self
    }
    #[mode(State::Idle)]
    #[reaction(startup)]
    fn inactive(&self) {
        panic!("unexpected idle startup");
    }
}

fn execute(runner: Runner) -> anyhow::Result<Run> {
    let mut app = TopologyBuilder::new("modal_bank")?;
    app.component::<Parent>("main", ())?;
    for i in 0..WIDTH {
        let out = app
            .ports(&format!("main/node{i}"))?
            .output::<i32>("output")?;
        for j in 0..WIDTH {
            let input = app
                .ports(&format!("main/node{j}"))?
                .input::<i32>(&format!("input[{i}]"))?;
            app.connect(&out, &input)?;
        }
    }
    runner
        .with_timeout(std::time::Duration::from_nanos(1))
        .run(app.finish()?)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli())?;
    println!("Application stopped with {:?}", run.terminal);
    Ok(())
}
