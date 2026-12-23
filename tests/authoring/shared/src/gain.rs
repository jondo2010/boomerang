use contracts::Reexport as Ports;
use rx::prelude::*;
#[derive(Debug, Reactor)]
#[reactor(interface=Ports,config=u32)]
pub struct Gain {
    factor: u32,
}
#[reactions]
impl Gain {
    #[init]
    pub fn with_factor(factor: u32) -> Self {
        Self { factor }
    }

    #[reaction]
    fn scale(&self, x: &u32, mut y: Out<u32>) -> ReactionResult {
        y.set(*x * self.factor)
    }
}
#[derive(Resources)]
pub struct Private {
    tick: Timer,
}
pub struct Other(pub u32);
impl Reactor for Other {
    type Config = u32;
    type Interface = Ports;
    type Resources = Private;
    fn configure(c: &u32) -> Result<Private, rx::Error> {
        Ok(Private {
            tick: Timer::periodic(*c as u64),
        })
    }
}
#[reactions]
impl Other {
    #[init]
    fn from_config(factor: u32) -> Self {
        Self(factor)
    }
    #[reaction]
    fn scale(
        &self,
        #[trigger(input)] right: &u32,
        #[write(output)] mut result: Out<u32>,
    ) -> ReactionResult {
        result.set(self.0 * right)
    }
}
#[derive(Default, Reactor)]
pub struct Hello(pub bool);
#[reactions]
impl Hello {
    #[init]
    fn new(_: ()) -> Self {
        Self::default()
    }
    #[reaction(startup)]
    fn start(&mut self) {
        self.0 = true;
    }
    #[reaction(shutdown)]
    fn finish(&mut self) {
        assert!(self.0);
        self.0 = false;
    }
}
impl Gain {
    pub fn factor(&self) -> u32 {
        self.factor
    }
}
