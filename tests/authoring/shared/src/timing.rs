//! Compare direct child writes, delayed actions and shutdown at a timer boundary.
use core::time::Duration;
use rx::prelude::*;

#[derive(Resources)]
pub struct Children {
    probe: Child<Probe>,
    start: Once,
}

pub struct Parent;
impl Reactor for Parent {
    type Config = ();
    type Interface = ();
    type Resources = Children;
    fn configure(_: &()) -> Result<Children, Error> {
        Ok(Children {
            probe: Child::new(())?,
            start: Once(0),
        })
    }
}

#[reactions]
impl Parent {
    #[init]
    fn new(_: ()) -> Self {
        Self
    }
    #[reaction(start)]
    fn send(&self, #[write(probe.input)] mut input: Out<u32>) -> ReactionResult {
        input.set(42)
    }
}

#[derive(Interface, Default)]
pub struct Ports {
    input: Input<u32>,
}
#[derive(Resources)]
pub struct Timing {
    tick: Timer,
    delayed: Logical<()>,
}
impl Default for Timing {
    fn default() -> Self {
        Self {
            tick: Timer::periodic(1_000_000_000),
            delayed: Logical::default(),
        }
    }
}
#[derive(Reactor, Default)]
#[reactor(interface=Ports, resources=Timing)]
pub struct Probe {
    pub ticks: u32,
    pub deliveries: u32,
    pub shutdown: Option<(u32, bool)>,
}
#[reactions]
impl Probe {
    #[init]
    fn new(_: ()) -> Self {
        Self::default()
    }
    #[reaction]
    fn receive(
        &self,
        #[trigger(input)] input: &u32,
        mut delayed: Schedule<()>,
        tag: Tag,
    ) -> ReactionResult {
        assert_eq!((*input, tag), (42, Tag::ZERO));
        delayed.after(1, ())?;
        Ok(())
    }
    #[reaction(delayed)]
    fn observe(&mut self, tag: Tag, #[read(delayed)] delayed: Presence) {
        assert!(delayed.0);
        assert_eq!(tag, Tag::new(Duration::from_nanos(1), 0));
        self.deliveries += 1;
    }
    #[reaction(tick)]
    fn count(&mut self, tag: Tag) {
        assert_eq!(tag, Tag::new(Duration::from_secs(self.ticks.into()), 0));
        self.ticks += 1;
    }
    #[reaction(shutdown)]
    fn finish(&mut self, #[read(tick)] tick: Presence, tag: Tag) {
        assert_eq!(tag.offset(), Duration::from_secs(3));
        assert!(self.shutdown.is_none());
        self.shutdown = Some((self.ticks, tick.0));
    }
}
impl Probe {
    pub fn check(&self) {
        assert_eq!(self.deliveries, 1);
        assert!(matches!(self.ticks, 3 | 4));
        assert_eq!(self.shutdown.expect("missing shutdown").0, self.ticks);
    }
}
