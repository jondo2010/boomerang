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

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
static DROPS: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];
struct Ticket(u32, Option<bool>);
impl PortPayload for Ticket {
    const KEY: SchemaKey = SchemaKey::new("test/modal-edge/v1");
}

impl Drop for Ticket {
    fn drop(&mut self) {
        if let Some(history) = self.1 {
            DROPS[usize::from(history)].fetch_add(1, Ordering::SeqCst);
        }
    }
}

#[derive(Interface, Default)]
struct SourcePorts {
    out: Output<Ticket>,
}

#[derive(Reactor)]
#[reactor(interface = SourcePorts, config = bool)]
struct Source(bool);
#[reactions]
impl Source {
    #[init]
    fn new(history: bool) -> Self {
        Self(history)
    }
    #[reaction(startup)]
    fn send(&self, tag: Tag, mut out: Out<Ticket>) -> ReactionResult {
        assert_eq!(tag, Tag::new(Duration::from_nanos(1), 1));
        out.set(Ticket(1, Some(self.0)))
    }
}

#[derive(Interface, Default)]
struct SinkPorts {
    input: Input<Ticket>,
}

#[derive(Reactor)]
#[reactor(interface = SinkPorts)]
struct Sink(Vec<Tag>);
#[reactions]
impl Sink {
    #[init]
    fn new(_: ()) -> Self {
        Self(vec![])
    }
    #[reaction]
    fn receive(&mut self, input: &Ticket, tag: Tag, stop: Stop) -> ReactionResult {
        assert_eq!(input.0, 1);
        self.0.push(tag);
        stop.request()
    }
}

#[derive(Resources)]
struct Local {
    modes: Modes<State>,
    pulse: Logical<()>,
    #[mode(State::Active)]
    source: Child<Source>,
    #[mode(State::Active)]
    sink: Child<Sink>,
    #[mode(State::Active)]
    via_action: Child<Sink>,
    #[mode(State::Active)]
    pending: Logical<u32>,
}

struct Parent {
    history: bool,
    entered: bool,
    resumed: bool,
    queued: bool,
}

impl Reactor for Parent {
    type Config = bool;
    type Resources = Local;
    type Interface = ();
    fn configure(history: &bool) -> Result<Local, Error> {
        Ok(Local {
            modes: Default::default(),
            pulse: Default::default(),
            source: Child::new(*history)?,
            sink: Child::new(())?,
            via_action: Child::new(())?,
            pending: Logical::new(5),
        })
    }

    fn connections(
        _: &ReactorPorts<Self>,
        children: &ReactorChildren<Self>,
    ) -> impl IntoIterator<Item = Connection> {
        [connect(&children.source.out, &children.sink.input).after(Duration::from_nanos(5))]
    }
}

#[reactions]
impl Parent {
    #[init]
    fn new(history: bool) -> Self {
        Self {
            history,
            entered: false,
            resumed: false,
            queued: false,
        }
    }
    #[reaction(startup)]
    fn start(&self, #[schedule(pulse)] mut pulse: Schedule<()>) -> ReactionResult {
        for ns in [1, 3, 10] {
            pulse.after(ns, ())?;
        }
        Ok(())
    }
    #[mode(State::Idle)]
    #[reaction(pulse)]
    fn activate(&mut self, tag: Tag, #[reset(State::Active)] next: Transition) -> ReactionResult {
        if tag.offset() == Duration::from_nanos(1) {
            self.entered = true;
            next.request()?;
        } else if !self.history {
            self.resumed = true;
            next.request()?;
        }
        Ok(())
    }
    #[mode(State::Idle)]
    #[reaction(pulse)]
    fn resume(&mut self, tag: Tag, #[history(State::Active)] next: Transition) -> ReactionResult {
        if self.history && tag.offset() == Duration::from_nanos(10) {
            self.resumed = true;
            next.request()?;
        }
        Ok(())
    }
    #[mode(State::Active)]
    #[reaction(pulse)]
    fn pause(&self, tag: Tag, #[reset(State::Idle)] next: Transition) -> ReactionResult {
        assert_eq!(tag.offset(), Duration::from_nanos(3));
        assert!(self.queued);
        assert_eq!(DROPS[usize::from(self.history)].load(Ordering::SeqCst), 0);
        next.request()
    }
    #[mode(State::Active)]
    #[reaction]
    fn queue(
        &mut self,
        #[trigger(source.out)] value: &Ticket,
        #[schedule(pending)] mut pending: Schedule<u32>,
    ) -> ReactionResult {
        assert!(!self.queued);
        assert_eq!(value.0, 1);
        pending.now(value.0)?;
        self.queued = true;
        Ok(())
    }
    #[mode(State::Active)]
    #[reaction]
    fn deliver(
        &self,
        #[trigger(pending)] value: &u32,
        #[write(via_action.input)] mut input: Out<Ticket>,
    ) -> ReactionResult {
        input.set(Ticket(*value, None))
    }
}

fn execute(runner: Runner, history: bool) -> anyhow::Result<Run> {
    let mut app = TopologyBuilder::new("modal_delay")?;
    app.component::<Parent>("main", history)?;
    runner
        .with_timeout(Duration::from_nanos(15))
        .run(app.finish()?)
}

fn main() -> anyhow::Result<()> {
    let run = execute(Runner::from_cli(), true)?;
    println!(
        "Delivery tags: {:?}",
        run.state::<Sink>("main/sink").unwrap().0
    );
    Ok(())
}
