use rx::prelude::*;
use std::time::Duration;
#[derive(Default, Interface)]
pub struct Outputs {
    pub streams: [Stream; 2],
}
#[derive(Default, Interface)]
pub struct Stream {
    pub out: Output<u32>,
    pub status: Output<u32>,
}
#[derive(Resources, Default)]
pub struct Local {
    events: Events,
}
#[derive(Resources, Default)]
pub struct Events {
    again: Logical<u32>,
}
pub struct Burst {
    pub first: u32,
    second: u32,
}

pub fn burst() -> Burst {
    Burst {
        first: 11,
        second: 22,
    }
}

pub struct Source(Burst);
impl Reactor for Source {
    type Interface = Outputs;
    type Config = Burst;
    type Resources = Local;
    fn configure(_: &Burst) -> Result<Local, rx::Error> {
        Ok(Local::default())
    }
}
#[reactions]
impl Source {
    #[init]
    fn new(burst: Burst) -> Self {
        Self(burst)
    }
    #[reaction(startup)]
    fn start(&self, #[schedule(events.again)] mut again: Schedule<u32>) -> ReactionResult {
        again.after(1, self.0.first)?;
        again.after(2, self.0.second)?;
        Ok(())
    }
    #[reaction]
    fn publish(
        &self,
        #[trigger(events.again)] value: &u32,
        #[write(streams[1].out)] mut out: Out<u32>,
    ) -> ReactionResult {
        out.set(*value)
    }
}
#[derive(Default, Interface)]
pub struct Inputs {
    pub input: Input<u32>,
}
#[derive(Reactor)]
#[reactor(interface=Inputs)]
pub struct Sink(Vec<(Tag, u32)>);
#[reactions]
impl Sink {
    #[init]
    fn new(_: ()) -> Self {
        Self(Vec::new())
    }
    #[reaction]
    fn receive(&mut self, input: &u32, tag: Tag) -> ReactionResult {
        if *input == 0 {
            return Err("empty sample");
        }
        self.0.push((tag, *input));
        Ok(())
    }
}
impl Sink {
    pub fn check(&self) {
        assert_eq!(
            self.0,
            [
                (Tag::new(Duration::from_nanos(6), 0), 11),
                (Tag::new(Duration::from_nanos(7), 0), 22)
            ]
        );
    }
}
