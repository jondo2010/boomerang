//! End-to-end delivery and coordinated shutdown around a positive-delay cycle.
#![deny(clippy::missing_docs_in_private_items)]

use boomerang_central_rti::compiled::{hosted::Server, CompiledRti};
use boomerang_hosted::FederateRunner;
use boomerang_runtime::{
    execution::setup::{ExecutionProfile, Pacing},
    time::{ExecutionEpoch, Tag},
};
use boomerang_runtime_types::image::{ReactorIndex, RtiImageView};
use std::{net::TcpListener, thread, time::Duration};

/// Network relay and both local relays.
#[allow(clippy::missing_docs_in_private_items, irrefutable_let_patterns)]
pub mod left_member {
    include!(concat!(env!("OUT_DIR"), "/left.rs"));
}
/// Second relay.
#[allow(clippy::missing_docs_in_private_items, irrefutable_let_patterns)]
pub mod right_member {
    include!(concat!(env!("OUT_DIR"), "/right.rs"));
}
/// Shared coordination image.
#[allow(clippy::missing_docs_in_private_items)]
pub mod rti {
    include!(concat!(env!("OUT_DIR"), "/feedback.rs"));
}

/// Neither peer can wait for the other to stop before draining its last input.
#[test]
fn feedback_drains_before_both_members_stop() {
    let view = RtiImageView::new(rti::COORDINATION_IMAGE, rti::COORDINATION_MEMBERS).unwrap();
    let coordinator = CompiledRti::coordinated(view, rti::COORDINATION_IDENTITY).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let timeout = Duration::from_secs(5);
    let server = thread::spawn(move || {
        Server::new(listener, coordinator, rti::wire_contract(), timeout)
            .unwrap()
            .serve()
    });
    let profile = ExecutionProfile {
        epoch: ExecutionEpoch(1),
        pacing: Pacing::Native,
        physical_mapping: true,
        allow_execute_late: false,
    };
    let left = thread::spawn(move || {
        FederateRunner::new(timeout)
            .unwrap()
            .run(left_member::HostedParts::prepare(profile).unwrap(), address)
    });
    let right = FederateRunner::new(timeout).unwrap().run(
        right_member::HostedParts::prepare(profile).unwrap(),
        address,
    );
    let left = left.join().unwrap();
    let outcome = server.join().unwrap();
    for (report, count) in [(&left, 4), (&right, 1)] {
        assert!(
            report.failure.is_none() && report.shutdown_acknowledged,
            "{report:?}, {outcome:?}"
        );
        // Both members must have sent through 50 ms to enable the first stop request at 75 ms.
        let cutoff = report.stop_tag.unwrap();
        if cfg!(feature = "delayed") {
            // The delay starts at the shared floor, including the observer's pending values.
            assert!(cutoff >= Tag::new(Duration::from_millis(300), 0));
            assert_eq!(cutoff.microstep(), 0);
        } else {
            assert!(cutoff > Tag::new(Duration::from_millis(250), 0));
        }
        assert_eq!(report.enclaves.len(), count);
        for (name, enclave) in &report.enclaves {
            assert!(enclave.is_graceful(), "{name:?}");
            let expected = if name.as_str() == "observer" {
                // The last send can occur before the snapshot or during draining.
                3 + u64::from(cutoff > Tag::new(Duration::from_millis(275), 0))
            } else {
                5
            };
            assert_eq!(
                enclave.effects[&ReactorIndex::new(0)].commitments,
                expected,
                "{name:?}"
            );
        }
    }
    assert_eq!(left.stop_tag, right.stop_tag);
    outcome.unwrap();
}
