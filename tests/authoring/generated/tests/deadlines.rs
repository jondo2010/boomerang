use rx as api;
use rx::runtime::{Clock, ClockSample, ExecutionEpoch, ExecutionError};
#[path = "../../shared/src/deadlines.rs"]
mod deadlines;
#[allow(dead_code)]
mod generated {
    include!(concat!(env!("OUT_DIR"), "/deadlines.rs"));
}
struct Sample(u64);
impl Clock for Sample {
    fn sample(&mut self) -> Result<ClockSample, ExecutionError> {
        Ok(ClockSample {
            epoch: ExecutionEpoch(1),
            elapsed: core::time::Duration::from_nanos(self.0),
        })
    }
}
#[test]
fn boundary_selects_one_effect() {
    for (ns, expected) in [(0, (1, 0, 1)), (1, (0, 1, 0))] {
        use rx::runtime::telemetry::{ObservationState, SchedulerLifecycle};
        let source = std::sync::Arc::new(ObservationState::new(std::time::Instant::now()));
        let (_, states) = generated::run_with_clock(
            generated::config(),
            None,
            Sample(ns),
            true,
            source.clone().into(),
            |_, _| panic!("unexpected wait"),
        )
        .unwrap();
        let snapshot = source.snapshot(std::time::Instant::now()).unwrap();
        assert_eq!(snapshot.lifecycle, SchedulerLifecycle::Stopped);
        assert_eq!(snapshot.processed_reactions, 1 + u64::from(expected.2));
        assert_eq!(
            snapshot.event_queue_enforced_limit,
            Some(snapshot.event_queue_reserved_capacity)
        );
        let state = states.instance_main;
        assert_eq!((state.0, state.1, state.2), expected);
    }
}
