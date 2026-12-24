use rx::{reactions, Physical, Reactor, Resources, TopologyBuilder};
use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

#[derive(Default, Resources)]
struct Inputs {
    reply: Physical<u32>,
}
#[derive(Reactor)]
#[reactor(resources=Inputs,config=Arc<AtomicUsize>)]
struct Receiver(Vec<u32>);
#[reactions]
impl Receiver {
    #[init]
    fn new(count: Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::SeqCst);
        Self(Vec::new())
    }
    #[reaction]
    fn receive(&mut self, #[trigger(reply)] value: &u32) {
        self.0.push(*value);
    }
}
fn graph(count: Arc<AtomicUsize>) -> anyhow::Result<rx::ConfiguredGraph> {
    let mut app = TopologyBuilder::new("async_input")?;
    app.component::<Receiver>("main", count)?;
    app.finish()
}
#[test]
fn physical_requires_native_before_initialization() -> anyhow::Result<()> {
    let count = Arc::new(AtomicUsize::new(0));
    let mut app = graph(count.clone())?;
    assert!(app.physical_input::<u64>("main", "reply").is_err());
    assert!(app.run_logical(None).is_err());
    assert_eq!(count.load(Ordering::SeqCst), 0);
    Ok(())
}
#[test]
fn input_keeps_idle_machine_alive() -> anyhow::Result<()> {
    let mut app = graph(Default::default())?;
    let tx = app.physical_input::<u32>("main", "reply")?;
    let worker = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(5));
        for i in 0..10 {
            tx.send(i * 2).unwrap();
            tx.send(i * 2 + 1).unwrap();
        }
    });
    let run = app.run()?;
    worker.join().unwrap();
    assert_eq!(
        run.state::<Receiver>("main").unwrap().0,
        (0..20).collect::<Vec<_>>()
    );
    Ok(())
}
#[test]
fn timeout_closes_retained_producer() -> anyhow::Result<()> {
    let mut app = graph(Default::default())?;
    let tx = app.physical_input::<u32>("main", "reply")?;
    let compiled = app.compile()?;
    let start = std::time::Instant::now();
    let run = compiled.run(rx::RunOptions {
        timeout: Some(Duration::from_millis(20)),
        ..Default::default()
    })?;
    assert!(start.elapsed() >= Duration::from_millis(20));
    assert_eq!(
        std::thread::spawn(move || tx.send(42)).join().unwrap(),
        Err(42)
    );
    assert!(run.state::<Receiver>("main").unwrap().0.is_empty());
    Ok(())
}

#[derive(Resources)]
struct Period {
    tick: rx::Timer,
}
impl Default for Period {
    fn default() -> Self {
        Self {
            tick: rx::Timer::periodic(1_000_000),
        }
    }
}
type Requests = std::sync::mpsc::Sender<u32>;
#[derive(Reactor)]
#[reactor(resources=Period,config=Requests)]
struct Requester(Requests, u32);
#[reactions]
impl Requester {
    #[init]
    fn new(requests: Requests) -> Self {
        Self(requests, 0)
    }
    #[reaction(tick)]
    fn request(&mut self) {
        if self.1 < 10 {
            self.0.send(self.1).unwrap();
            self.1 += 1;
        }
    }
}
#[test]
fn timer_requests_receive_two_replies_each() -> anyhow::Result<()> {
    let (requests, worker) = std::sync::mpsc::channel();
    let mut app = TopologyBuilder::new("callbacks")?;
    app.component::<Receiver>("main", Default::default())?;
    app.component::<Requester>("requests", requests)?;
    let mut graph = app.finish()?;
    let tx = graph.physical_input::<u32>("main", "reply")?;
    let join = std::thread::spawn(move || {
        for _ in 0..10 {
            let n = worker.recv_timeout(Duration::from_secs(2)).unwrap();
            tx.send(n * 2).unwrap();
            tx.send(n * 2 + 1).unwrap();
        }
    });
    let run = graph.compile()?.run(rx::RunOptions {
        timeout: Some(Duration::from_millis(200)),
        ..Default::default()
    })?;
    join.join().unwrap();
    assert_eq!(run.state::<Requester>("requests").unwrap().1, 10);
    assert_eq!(
        run.state::<Receiver>("main").unwrap().0,
        (0..20).collect::<Vec<_>>()
    );
    Ok(())
}

type Rendezvous = Arc<std::sync::Barrier>;
#[derive(Reactor)]
#[reactor(config=Rendezvous)]
struct Failing(Rendezvous);
#[reactions]
impl Failing {
    #[init]
    fn new(sync: Rendezvous) -> Self {
        Self(sync)
    }
    #[reaction(startup)]
    fn fail(&self) -> rx::ReactionResult {
        self.0.wait();
        Err("producer must be released")
    }
}
#[test]
fn worker_failure_releases_waiting_producer() -> anyhow::Result<()> {
    let rendezvous = Arc::new(std::sync::Barrier::new(2));
    let mut app = TopologyBuilder::new("failure")?;
    app.component::<Receiver>("main", Default::default())?;
    app.component::<Failing>("failure", rendezvous.clone())?;
    let mut graph = app.finish()?;
    let tx = graph.physical_input::<u32>("main", "reply")?;
    let producer = std::thread::spawn(move || {
        rendezvous.wait();
        tx.send(42)
    });
    let error = graph.run().err().expect("callback failed");
    assert_eq!(error.to_string(), "producer must be released");
    assert_eq!(producer.join().unwrap(), Err(42));
    Ok(())
}
