//! Generated attachment sends each Source value to both compiled Sink Enclaves.
//!
//! Source registers before either destination. Sink registration reverses their generated module order.
//! Observations identify each concrete destination and verify that both receive each shared, move-only payload.

use crate::{consumer, generated, profile, SinkState, DROPS};
use boomerang_hosted::{DeploymentRunner, ExecutionOptions, NativeClock, NativeLeaseStorage};
use boomerang_runtime::execution::deployment::{PrepareDeployment, WithStateFactories};
use boomerang_runtime::sched::{lifecycle::StopRequest, machine::Terminal};
use boomerang_runtime::{
    error::ExecutionError,
    storage::{LeasePoolFactory, LeaseStorage},
    time::ExecutionEpoch,
};
use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::Duration,
};

/// Observes actual pool preparation without changing native insertion, retention, or payload ownership.
struct Leases;
static CREATED_POOLS: AtomicUsize = AtomicUsize::new(0);
impl LeaseStorage for Leases {
    const CAPACITY: usize = 32;
    type Lease<T: 'static> = <NativeLeaseStorage<32> as LeaseStorage>::Lease<T>;
    type Pool<T: 'static> = <NativeLeaseStorage<32> as LeaseStorage>::Pool<T>;
    fn insert<T: 'static>(
        pool: &Self::Pool<T>,
        value: T,
    ) -> Result<Self::Lease<T>, (ExecutionError, T)> {
        NativeLeaseStorage::<32>::insert(pool, value)
    }
    fn retain<T: 'static>(lease: &Self::Lease<T>) -> Result<Self::Lease<T>, ExecutionError> {
        NativeLeaseStorage::<32>::retain(lease)
    }
}
impl LeasePoolFactory for Leases {
    fn create_pool<T: 'static>(epoch: ExecutionEpoch) -> Result<Self::Pool<T>, ExecutionError> {
        assert_eq!(
            std::thread::current().name(),
            Some("source"),
            "pool preparation must run on Source's assigned worker"
        );
        CREATED_POOLS.fetch_add(1, Ordering::SeqCst);
        NativeLeaseStorage::<32>::create_pool(epoch)
    }
}

fn sink(record: mpsc::Sender<(&'static str, u32)>, name: &'static str) -> consumer::SinkState {
    assert_eq!(
        CREATED_POOLS.load(Ordering::SeqCst),
        1,
        "the shared source pool must exist before either Sink initializes"
    );
    consumer::SinkState {
        state: SinkState {
            on_receive: Box::new(move |_, value| record.send((name, value.0)).unwrap()),
        },
    }
}

pub fn trace() {
    let initial_drops = DROPS.load(Ordering::SeqCst);
    let profile = profile();
    let parts = generated::DeploymentParts::<Leases>::prepare(profile).unwrap();
    let clock = NativeClock::new(profile.epoch);
    let mut runner = DeploymentRunner::new(ExecutionOptions::default());
    let (record, received) = mpsc::channel();
    let first = record.clone();
    runner
        .add_prepared_deployment(
            parts.with_state_factories(generated::StateFactories {
                state_source: || crate::producer::SourceState {
                    state: crate::source_state(),
                },
                state_sink: move || sink(first, "sink"),
                state_second: move || sink(record, "second"),
            }),
            clock,
        )
        .unwrap();
    let control = runner.handle();
    let execution = std::thread::spawn(move || runner.run());
    let mut actual = (0..4)
        .map(|_| received.recv_timeout(Duration::from_secs(10)).unwrap())
        .collect::<Vec<_>>();
    actual.sort();
    assert_eq!(
        actual,
        [("second", 7), ("second", 8), ("sink", 7), ("sink", 8)]
    );
    control
        .stop(StopRequest::Graceful {
            delay: Duration::ZERO,
        })
        .unwrap();
    let report = execution.join().unwrap();
    assert!(report.failure.is_none(), "{report:?}");
    assert_eq!(report.workers.len(), 3);
    assert!(
        report.workers.values().all(|worker| worker.joined
            && worker.execution.cleanup_complete
            && worker.execution.terminal == Some(Terminal::Graceful)),
        "{report:?}"
    );
    assert_eq!(DROPS.load(Ordering::SeqCst) - initial_drops, 2);
    assert_eq!(
        CREATED_POOLS.load(Ordering::SeqCst),
        1,
        "fanout must share one pool for the source port"
    );
    println!("MULTI_OK fanout destinations=2 deliveries=4 payload_drops=2 joined=3");
}

#[test]
fn generated_fanout_resolves_each_compiled_peer() {
    trace();
}
