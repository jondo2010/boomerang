//! Scheduled regression for repeated logical actions, including move-only ownership.
use core::sync::atomic::{AtomicUsize, Ordering};
use rx::prelude::*;
static DROPS: AtomicUsize = AtomicUsize::new(0);
pub struct Ticket(u32);
impl rx::PortPayload for Ticket {
    const KEY: rx::SchemaKey = rx::SchemaKey::new("tests/ticket/v1");
}
impl Drop for Ticket {
    fn drop(&mut self) {
        DROPS.fetch_add(1, Ordering::SeqCst);
    }
}
#[derive(Default, Interface)]
pub struct Ports {
    x: Input<u32>,
    y: Input<u32>,
}
#[derive(Reactor)]
#[reactor(interface=Ports)]
pub struct Receiver(Vec<(Tag, Option<u32>, Option<u32>)>);
#[reactions]
impl Receiver {
    #[init]
    fn new(_: ()) -> Self {
        Self(Vec::new())
    }
    #[reaction]
    fn input(&mut self, tag: Tag, #[trigger(x)] x: Option<&u32>, #[trigger(y)] y: Option<&u32>) {
        self.0.push((tag, x.copied(), y.copied()));
    }
}
#[derive(Resources)]
pub struct Local {
    sink: Child<Receiver>,
    next: Logical<Ticket>,
    again: Logical<u32>,
    delayed: Logical<Option<i32>>,
}
pub struct Source {
    loopback: Vec<(Tag, u32)>,
    delayed: Vec<(Tag, Option<Option<i32>>)>,
}
impl Reactor for Source {
    type Config = ();
    type Interface = ();
    type Resources = Local;
    fn configure(_: &()) -> Result<Local, Error> {
        Ok(Local {
            sink: Child::new(())?,
            next: Default::default(),
            again: Default::default(),
            delayed: Logical::new(100_000_000),
        })
    }
}
#[reactions]
impl Source {
    #[init]
    fn new(_: ()) -> Self {
        Self {
            loopback: Vec::new(),
            delayed: Vec::new(),
        }
    }
    #[reaction(startup)]
    fn start(
        &self,
        #[write(sink.x)] mut x: Out<u32>,
        #[schedule(next)] mut next: Schedule<Ticket>,
        #[schedule(again)] mut again: Schedule<u32>,
        #[schedule(delayed)] mut delayed: Schedule<Option<i32>>,
    ) -> ReactionResult {
        x.set(1)?;
        next.now(Ticket(2))?;
        next.now(Ticket(3))?;
        again.now(1)?;
        again.after(100_000_000, 42)?;
        delayed.now(Some(100))?;
        delayed.after(50_000_000, Some(-100))?;
        delayed.after(100_000_000, None)?;
        Ok(())
    }
    #[reaction]
    fn send(
        &self,
        #[trigger(next)] value: &Ticket,
        #[write(sink.y)] mut y: Out<u32>,
    ) -> ReactionResult {
        y.set(value.0)
    }
    #[reaction]
    fn repeat(
        &mut self,
        tag: Tag,
        #[trigger(again)] value: &u32,
        #[schedule(again)] mut again: Schedule<u32>,
    ) -> ReactionResult {
        self.loopback.push((tag, *value));
        if *value == 1 {
            again.now(2)?;
            again.now(3)?;
        }
        Ok(())
    }
    #[reaction]
    fn presence(
        &mut self,
        tag: Tag,
        #[trigger(again)] _tick: Option<&u32>,
        #[trigger(delayed)] delayed: Option<&Option<i32>>,
    ) {
        self.delayed.push((tag, delayed.copied()));
    }
}
pub fn check(source: &Source, sink: &Receiver) {
    let tag = |n| Tag::new(core::time::Duration::ZERO, n);
    let ms = |n| Tag::new(core::time::Duration::from_millis(n), 0);
    assert_eq!(
        source.loopback,
        [(tag(1), 1), (tag(2), 2), (tag(3), 3), (ms(100), 42)]
    );
    assert_eq!(
        source.delayed,
        [
            (tag(1), None),
            (tag(2), None),
            (tag(3), None),
            (ms(100), Some(Some(100))),
            (ms(150), Some(Some(-100))),
            (ms(200), Some(None))
        ]
    );
    assert_eq!(
        sink.0,
        [
            (tag(0), Some(1), None),
            (tag(1), None, Some(2)),
            (tag(2), None, Some(3))
        ]
    );
    assert_eq!(DROPS.load(Ordering::SeqCst), 2);
}
