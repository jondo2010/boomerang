//! Check final publication when logical execution ends before a regular sample.

use crate::runner::RunnerCli;
use boomerang::prelude::*;
use boomerang_runtime_types::observation::SchedulerLifecycle;
use boomerang_telemetry::{SourceRole, TelemetryRecord, TelemetryValue, MAX_DATAGRAM_BYTES};
use clap::Parser;
use std::{net::UdpSocket, time::Duration};

/// Complete one callback without a physical delay.
#[derive(Default, Reactor)]
struct Once;

#[reactions]
impl Once {
    #[reaction(startup)]
    fn start(&mut self) {}
}

#[test]
fn fast_forward_exports_the_final_scheduler_state() -> anyhow::Result<()> {
    let socket = UdpSocket::bind("127.0.0.1:0")?;
    socket.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut runner = RunnerCli::try_parse_from([
        "once",
        "--fast-forward",
        "--telemetry-endpoint",
        &socket.local_addr()?.to_string(),
        "--telemetry-run-id",
        "abababababababababababababababab",
        "--telemetry-period-ms",
        "60000",
    ])?;
    let _early = runner.start_tracing()?;
    let mut graph = ApplicationBuilder::immediate("once")?;
    graph.component::<Once>("main", ())?;
    runner.runner.run(graph.finish()?)?;

    let mut bytes = [0; MAX_DATAGRAM_BYTES];
    loop {
        let length = socket.recv(&mut bytes)?;
        let record =
            TelemetryRecord::decode(&bytes[..length], &mut [0; MAX_DATAGRAM_BYTES]).unwrap();
        assert_eq!(record.run_id, [0xab; 16]);
        assert_eq!(record.source.role, SourceRole::Standalone);
        if let TelemetryValue::Scheduler(snapshot) = record.value {
            if snapshot.lifecycle == SchedulerLifecycle::Stopped {
                assert_eq!(snapshot.processed_reactions, 1);
                return Ok(());
            }
        }
    }
}
