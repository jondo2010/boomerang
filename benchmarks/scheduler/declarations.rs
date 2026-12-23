/// Messages produced by each graph.
pub const MESSAGES: usize = 32;
/// Payload representation in benchmark identities.
pub const PAYLOAD: &str = if cfg!(feature = "owned") {
    if cfg!(feature = "move-only") {
        "move-only32"
    } else {
        "owned32"
    }
} else {
    "u64"
};

/// Heap payload that rejects accidental Clone requirements in either scheduler.
#[cfg(feature = "owned")]
#[cfg_attr(not(feature = "move-only"), derive(Clone))]
#[derive(Debug)]
pub struct Value(Box<[u64; 4]>);
#[cfg(not(feature = "owned"))]
pub type Value = u64;

/// Application observations checked outside timed execution.
#[derive(Debug, Default)]
pub struct State {
    calls: [u64; 4],
    sum: u64,
    sent: usize,
}

fn input(index: usize) -> u64 {
    index as u64 * 17 + 7
}
fn record(state: &mut State, event: usize, n: u64) {
    state.calls[event] += 1;
    state.sum += n;
}
fn produce(state: &mut State) -> Value {
    let n = input(state.sent);
    state.sent += 1;
    value(n)
}
#[cfg(feature = "owned")]
fn value(n: u64) -> Value {
    Value(Box::new([n, n ^ 0x55, n + 1, n + 2]))
}
#[cfg(not(feature = "owned"))]
fn value(n: u64) -> Value {
    n
}
#[cfg(feature = "owned")]
fn number(value: &Value) -> u64 {
    std::hint::black_box(value.0[0])
}
#[cfg(not(feature = "owned"))]
fn number(value: &Value) -> u64 {
    std::hint::black_box(*value)
}

#[cfg(feature = "owned")]
impl boomerang::PortPayload for Value {
    const KEY: boomerang::SchemaKey = boomerang::SchemaKey::new("bench/owned32/v1");
}

use boomerang::prelude::*;

#[derive(Interface, Default)]
pub struct Outputs {
    pub output: Output<Value>,
}

#[derive(Resources, Default)]
pub struct Actions {
    next: Logical<Value>,
}

#[derive(Reactor)]
#[reactor(interface = Outputs, resources = Actions)]
pub struct Source(State);

#[reactions]
impl Source {
    #[init]
    fn new(_: ()) -> Self {
        Self(State::default())
    }

    #[reaction(startup)]
    fn start(&mut self, mut next: Schedule<Value>) -> ReactionResult {
        record(&mut self.0, 0, 0);
        next.after(1, produce(&mut self.0))?;
        Ok(())
    }

    #[reaction]
    fn send(
        &mut self,
        #[trigger(next)] message: &Value,
        mut output: Out<Value>,
        mut next: Schedule<Value>,
    ) -> ReactionResult {
        let n = number(message);
        record(&mut self.0, 1, n);
        output.set(value(n))?;
        if self.0.sent < MESSAGES {
            next.after(1, produce(&mut self.0))?;
        }
        Ok(())
    }

    #[reaction(shutdown)]
    fn finish(&mut self) {
        record(&mut self.0, 3, 0);
    }
}

#[derive(Interface, Default)]
pub struct Ports {
    pub input: Input<Value>,
    pub output: Output<Value>,
}

#[derive(Reactor)]
#[reactor(interface = Ports)]
pub struct Hop(State);

#[reactions]
impl Hop {
    #[init]
    fn new(_: ()) -> Self {
        Self(State::default())
    }

    #[reaction]
    fn receive(&mut self, input: &Value, mut output: Out<Value>) -> ReactionResult {
        let n = number(input);
        record(&mut self.0, 2, n);
        output.set(value(n))
    }

    #[reaction(shutdown)]
    fn finish(&mut self) {
        record(&mut self.0, 3, 0);
    }
}
