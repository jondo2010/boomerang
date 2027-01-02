use rx::{reactions, Logical, ReactionResult, Reactor, Resources, Schedule, Tag};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
type Meeting = Arc<(std::sync::Mutex<usize>, std::sync::Condvar)>;
type Config = (Arc<AtomicUsize>, Option<(Meeting, bool)>);
struct Value(u32, Arc<AtomicUsize>);
impl rx::PortPayload for Value {
    const KEY: rx::SchemaKey = rx::SchemaKey::new("test/burst/v1");
}
impl Drop for Value {
    fn drop(&mut self) {
        self.1.fetch_add(1, Ordering::SeqCst);
    }
}
#[derive(Default, Resources)]
pub struct Local {
    next: Logical<Value>,
}
#[derive(Reactor)]
#[reactor(interface=(),resources=Local, config=Config)]
pub struct Burst {
    starts: u32,
    meeting: Option<(Meeting, bool)>,
    drops: Arc<AtomicUsize>,
    seen: Vec<(Tag, u32)>,
}
#[reactions]
impl Burst {
    #[init]
    fn new(config: Config) -> Self {
        Self {
            starts: 0,
            drops: config.0,
            meeting: config.1,
            seen: Vec::new(),
        }
    }
    #[reaction(startup)]
    fn start(&mut self, #[schedule(next)] mut next: Schedule<Value>) -> ReactionResult {
        self.starts += 1;
        if let Some((meeting, wait_for_peer)) = &self.meeting {
            let (lock, changed) = meeting.as_ref();
            let mut count = lock.lock().unwrap();
            *count += 1;
            changed.notify_all();
            // Both callbacks must enter before either can finish. In the success
            // case the left callback also waits for the right journal to fill.
            let required = if *wait_for_peer { 3 } else { 2 };
            let (count, _) = changed
                .wait_timeout_while(count, std::time::Duration::from_secs(2), |n| *n < required)
                .unwrap();
            if *count < required {
                return Err("independent callbacks did not overlap");
            }
        }
        for i in 0..97 {
            if let Err(rejected) = next.now(Value(i, self.drops.clone())) {
                assert_eq!(rejected.value.0, i);
                return Err(rejected.reason);
            }
        }
        if let Some((meeting, false)) = &self.meeting {
            let (lock, changed) = meeting.as_ref();
            *lock.lock().unwrap() += 1;
            changed.notify_all();
        }
        Ok(())
    }
    #[reaction]
    fn accept(&mut self, tag: Tag, #[trigger(next)] value: &Value) {
        self.seen.push((tag, value.0));
    }
}
#[test]
fn burst_grows_without_replaying_startup() -> anyhow::Result<()> {
    let drops = Arc::new(AtomicUsize::new(0));
    let mut app = rx::ApplicationBuilder::immediate("burst")?;
    let handle = app.component::<Burst>("main", (drops.clone(), None))?;
    use rx::runtime::telemetry::{ObservationState, SchedulerLifecycle};
    let source = Arc::new(ObservationState::new(std::time::Instant::now()));
    let mut graph = app.finish()?;
    graph.observe(source.clone());
    let mut run = graph.run_logical(None)?;
    let sample = source.snapshot(std::time::Instant::now()).unwrap();
    assert_eq!(sample.lifecycle, SchedulerLifecycle::Stopped);
    assert_eq!(sample.processed_reactions, 98);
    assert_eq!(sample.scheduled_actions, 97);
    assert_eq!(sample.event_queue_occupancy, 0);
    assert_eq!(sample.event_queue_peak_occupancy, 97);
    assert!(sample.event_queue_reserved_capacity >= 97);
    assert_eq!(sample.event_queue_enforced_limit, None);
    assert!(sample.completed_logical_tags >= 97);
    assert!(sample.last_logical_progress_ns.is_some());
    let burst = run.take_state::<Burst>(&handle).unwrap();
    assert_eq!(burst.starts, 1);
    assert_eq!(drops.load(Ordering::SeqCst), 97);
    assert_eq!(
        burst.seen,
        (0..97)
            .map(|i| (Tag::new(core::time::Duration::ZERO, u64::from(i) + 1), i))
            .collect::<Vec<_>>()
    );
    Ok(())
}

#[test]
fn explicit_ceilings_reject_the_burst() -> anyhow::Result<()> {
    use rx::runtime::StorageLimits;
    for limits in [
        StorageLimits {
            payloads: Some(0),
            ..Default::default()
        },
        StorageLimits {
            commands: Some(64),
            ..Default::default()
        },
        StorageLimits {
            events: Some(64),
            ..Default::default()
        },
        StorageLimits {
            payloads: Some(64),
            ..Default::default()
        },
    ] {
        let drops = Arc::new(AtomicUsize::new(0));
        let mut app = rx::ApplicationBuilder::immediate("burst")?;
        app.component::<Burst>("main", (drops.clone(), None))?;
        let graph = app.finish()?;
        let compiled = graph.compile()?;
        let error = compiled
            .run_with_limits(None, limits)
            .err()
            .expect("storage limit");
        if limits.payloads == Some(0) {
            assert!(matches!(
                error.downcast_ref::<rx::runtime::ExecutionError>(),
                Some(rx::runtime::ExecutionError::Capacity {
                    resource: "payloads"
                })
            ));
            assert_eq!(drops.load(Ordering::SeqCst), 0);
            continue;
        }
        assert_eq!(
            drops.load(Ordering::SeqCst),
            if limits.commands.is_some() { 65 } else { 97 }
        );
    }
    Ok(())
}

#[test]
fn independent_bursts_preserve_the_serial_trace() -> anyhow::Result<()> {
    if std::thread::available_parallelism()?.get() < 2 {
        return Ok(());
    }
    for workers in [std::num::NonZeroUsize::new(1), None] {
        let meeting = workers.is_none().then(Meeting::default);
        let drops = Arc::new(AtomicUsize::new(0));
        let mut app = rx::ApplicationBuilder::immediate("concurrent")?;
        for path in ["left", "right"] {
            app.component::<Burst>(
                path,
                (drops.clone(), meeting.clone().map(|m| (m, path == "left"))),
            )?;
        }
        let graph = app.finish()?;
        let run = graph.compile()?.run(rx::RunOptions {
            workers,
            ..Default::default()
        })?;
        for path in ["left", "right"] {
            let state = run.state::<Burst>(path).unwrap();
            assert_eq!(state.starts, 1);
            assert_eq!(
                state.seen,
                (0..97)
                    .map(|i| (Tag::new(core::time::Duration::ZERO, u64::from(i) + 1), i))
                    .collect::<Vec<_>>()
            );
        }
        assert_eq!(drops.load(Ordering::SeqCst), 194);
    }
    Ok(())
}

#[test]
fn failed_parallel_burst_releases_both_journals() -> anyhow::Result<()> {
    if std::thread::available_parallelism()?.get() < 2 {
        return Ok(());
    }
    let meeting = Meeting::default();
    let drops = Arc::new(AtomicUsize::new(0));
    let mut app = rx::ApplicationBuilder::immediate("failure")?;
    for path in ["left", "right"] {
        app.component::<Burst>(path, (drops.clone(), Some((meeting.clone(), false))))?;
    }
    let graph = app.finish()?;
    let mut options = rx::RunOptions::default();
    options.storage.commands = Some(64);
    assert!(graph.compile()?.run(options).is_err());
    assert_eq!(drops.load(Ordering::SeqCst), 130);
    Ok(())
}
