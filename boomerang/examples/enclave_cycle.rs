// Check feedback offsets locally. Deployment tests cover Enclave placement.
//
// Ported from LF https://github.com/lf-lang/lingua-franca/blob/master/test/Cpp/src/enclave/EnclaveCycle.lf
use boomerang::prelude::*;
use boomerang::runtime::Run;
use boomerang_util::runner::Runner;

use std::time::Duration;

#[derive(Interface, Default)]
struct Ports {
    input: Input<i32>,
    output: Output<i32>,
}

#[derive(Resources)]
struct Clock {
    tick: Timer,
}

impl Default for Clock {
    fn default() -> Self {
        Self {
            tick: Timer::periodic(100_000_000),
        }
    }
}

#[derive(Reactor)]
#[reactor(interface = Ports, resources = Clock)]
struct Ping {
    counter: i32,
    received: i32,
}

#[reactions]
impl Ping {
    #[init]
    fn new(_: ()) -> Self {
        Self {
            counter: 0,
            received: 0,
        }
    }
    #[reaction(tick)]
    fn send(&mut self, mut output: Out<i32>) -> ReactionResult {
        output.set(self.counter)?;
        self.counter += 1;
        Ok(())
    }
    #[reaction]
    fn receive(&mut self, input: &i32, tag: Tag) {
        assert_eq!(*input, self.received);
        assert_eq!(
            tag.offset(),
            Duration::from_millis(50 + 100 * (*input as u64))
        );
        self.received += 1;
    }
    #[reaction(shutdown)]
    fn report(&self) {
        println!("Ping received {} replies", self.received);
    }
}

#[derive(Reactor)]
#[reactor(interface = Ports)]
struct Pong(i32);
#[reactions]
impl Pong {
    #[init]
    fn new(_: ()) -> Self {
        Self(0)
    }
    #[reaction]
    fn receive(
        &mut self,
        #[trigger(input)] input: &i32,
        tag: Tag,
        mut output: Out<i32>,
    ) -> ReactionResult {
        assert_eq!(*input, self.0);
        assert_eq!(tag.offset(), Duration::from_millis(100 * (*input as u64)));
        self.0 += 1;
        output.set(*input)
    }
    #[reaction(shutdown)]
    fn report(&self) {
        println!("Pong received {} messages", self.0);
    }
}

fn execute(runner: Runner) -> anyhow::Result<Run> {
    let mut app = TopologyBuilder::new("enclave_cycle")?;
    let ping = app.component::<Ping>("ping", ())?;
    let pong = app.component::<Pong>("pong", ())?;
    app.connect(&ping.ports.output, &pong.ports.input)?;
    app.connect_after(
        &pong.ports.output,
        &ping.ports.input,
        Duration::from_millis(50),
    )?;
    runner
        .with_timeout(Duration::from_secs(1))
        .run(app.finish()?)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli())?;
    println!("Application stopped with {:?}", run.terminal);
    Ok(())
}
