//! Verify the generated network boundary and the hosted processes that use it.

#![deny(clippy::missing_docs_in_private_items)]

mod common;

use deployment_process::{Process, TIMEOUT};

#[cfg(feature = "mixed")]
use consumer::explicit_2fconsumer_2faudit::route_1 as input;
#[cfg(not(feature = "mixed"))]
use consumer::explicit_2fconsumer_2fsink::route_0 as input;
#[cfg(feature = "mixed")]
use producer::explicit_2fproducer_2fsource::route_0 as output;
#[cfg(not(feature = "mixed"))]
use producer::explicit_2fproducer_2fsource::route_1 as output;

/// Outbound scheduler and encoder from the producer artifact.
#[allow(clippy::missing_docs_in_private_items, irrefutable_let_patterns)]
pub mod producer {
    include!(concat!(env!("OUT_DIR"), "/producer.rs"));
}

/// Inbound scheduler and decoder from the consumer artifact.
#[allow(clippy::missing_docs_in_private_items, irrefutable_let_patterns)]
pub mod consumer {
    include!(concat!(env!("OUT_DIR"), "/consumer.rs"));
}

/// RTI tables and wire definitions from the same build as the local executable.
#[allow(clippy::missing_docs_in_private_items)]
pub mod rti {
    include!(concat!(env!("OUT_DIR"), "/rti.rs"));
}

/// A reversed placement can pass compiler validation but send data to the wrong process.
#[test]
fn source_reaches_consumer_without_logical_delay() {
    let members = rti::COORDINATION_MEMBERS;
    let image = rti::COORDINATION_IMAGE;
    let routes = image.routes();
    assert_eq!(routes.len(), if cfg!(feature = "mixed") { 2 } else { 3 });

    assert_eq!(input::WIRE, output::WIRE);
    let route = &routes[output::WIRE];
    assert_eq!(route.source(), producer::MEMBER);
    assert_eq!(route.target(), consumer::MEMBER);
    assert_eq!(members[route.source()], "producer");
    assert_eq!(members[route.target()], "consumer");
    assert_eq!(route.delay_nanos(), 0);
    #[cfg(feature = "delayed")]
    assert_eq!(
        routes[consumer::explicit_2fconsumer_2faudit::route_0::WIRE].delay_nanos(),
        250_000_000
    );
}

/// Use the same release policy as the standalone processes.
fn native_profile() -> boomerang_runtime::execution::setup::ExecutionProfile {
    use boomerang_runtime::execution::setup::{ExecutionProfile, Pacing};
    use boomerang_runtime::time::ExecutionEpoch;
    ExecutionProfile {
        epoch: ExecutionEpoch(1),
        pacing: Pacing::Native,
        physical_mapping: true,
        allow_execute_late: false,
    }
}

/// A mismatched member contract must be visible before opening a connection.
#[test]
fn members_share_the_rti_contract_and_prepare_their_own_storage() {
    use boomerang_hosted::NativeLeaseStorage;
    let profile = native_profile();
    producer::FederateParts::<NativeLeaseStorage<{ producer::PAYLOAD_SLOTS }>>::prepare(profile)
        .unwrap();
    consumer::FederateParts::<NativeLeaseStorage<{ consumer::PAYLOAD_SLOTS }>>::prepare(profile)
        .unwrap();
    if cfg!(feature = "mixed") {
        assert_eq!(
            producer::ENCLAVES,
            &[
                "explicit/producer/second",
                "explicit/producer/sink",
                "explicit/producer/source"
            ]
        );
        assert_eq!(consumer::ENCLAVES, &["explicit/consumer/audit"]);
    } else {
        assert_eq!(
            producer::ENCLAVES,
            &["explicit/producer/second", "explicit/producer/source"]
        );
        assert_eq!(
            consumer::ENCLAVES,
            &["explicit/consumer/audit", "explicit/consumer/sink"]
        );
    }
    assert_eq!(producer::COORDINATION_IDENTITY, rti::COORDINATION_IDENTITY);
    assert_eq!(consumer::COORDINATION_IDENTITY, rti::COORDINATION_IDENTITY);
    assert_eq!(producer::WIRE_MAPPING, rti::WIRE_MAPPING);
    assert_eq!(consumer::WIRE_MAPPING, rti::WIRE_MAPPING);
}

/// Exercise both independently generated port types with a multi-byte value.
#[test]
fn producer_bytes_decode_at_the_consumer() {
    let mut bytes = [0; 8];
    let length = output::encode(&u32::MAX, &mut bytes).unwrap();
    let value = input::decode(&bytes[..length], &mut [0; 8]).unwrap();
    assert_eq!(value, u32::MAX);
}

use std::time::{Duration, Instant};

/// Launch this deployment's coordinator on an ephemeral port.
fn start_server() -> (Process, String) {
    Process::start_server(env!("CARGO_BIN_EXE_test-rti"), &["--listen", "127.0.0.1:0"])
}

/// Start the real consumer for happy path and malformed payload coverage.
fn start_receiver() -> (Process, Process, String) {
    let (server, address) = start_server();
    let consumer = Process::start(
        env!("CARGO_BIN_EXE_test-federated"),
        &["consumer", "--rti", &address],
    );
    (server, consumer, address)
}

/// Codec-only checks cannot detect a lost publication, skipped reaction or premature completion.
#[test]
fn separate_reactors_preserve_timer_tags_until_sink_requests_stop() {
    let (server, consumer, address) = start_receiver();
    let start = Instant::now();
    let producer = Process::start(
        env!("CARGO_BIN_EXE_test-federated"),
        &["producer", "--rti", &address],
    );
    common::check_output(&producer.finish(true), producer::ENCLAVES);
    common::check_output(&consumer.finish(true), consumer::ENCLAVES);
    assert!(
        start.elapsed() >= Duration::from_secs(1),
        "native pacing was absent"
    );
    assert_eq!(server.finish(true), "RTI stopped\n");
}

use boomerang_central_rti::{
    compiled::{hosted, RtiReply, RtiReplySource, RtiRequest},
    WireTag,
};

/// Start the real receiver with a controllable, admitted producer.
fn controlled_producer() -> (Process, Process, hosted::HostedConnection) {
    let (server, consumer, address) = start_receiver();
    (server, consumer, admit_producer(&address))
}

/// Hold the source at tag zero until the test advances its progress.
fn admit_producer(address: &str) -> hosted::HostedConnection {
    let mut connection = hosted::connect(
        address.parse().unwrap(),
        producer::MEMBER,
        producer::wire_contract(),
        TIMEOUT,
    )
    .unwrap();
    let sink = connection.sink();
    sink.send(RtiRequest::Hello {
        identity: producer::COORDINATION_IDENTITY,
    })
    .unwrap();
    assert_eq!(
        connection.receive(TIMEOUT).unwrap(),
        Some(RtiReply::Started)
    );
    sink.send(RtiRequest::Ready).unwrap();
    assert_eq!(connection.receive(TIMEOUT).unwrap(), Some(RtiReply::Start));
    sink.send(RtiRequest::Publish {
        revision: 1,
        next_event: Some(WireTag::ZERO),
    })
    .unwrap();
    assert!(
        matches!(connection.receive(TIMEOUT).unwrap(), Some(RtiReply::Grant {revision: 1, tag}) if tag >= WireTag::ZERO)
    );
    connection
}

/// The source withholds completion. The receiver cannot execute to free a lease.
/// The first excess value must fail the whole deployment before any effect commits.
#[test]
fn exhausted_receiver_fails_while_waiting_for_authority() {
    use boomerang_hosted::{federated::FederateError, FederateRunner};
    use boomerang_runtime::error::ExecutionError;

    let (server, address) = start_server();
    let endpoint = address.parse().unwrap();
    let receiver = std::thread::spawn(move || {
        let parts = consumer::HostedParts::prepare(native_profile()).unwrap();
        FederateRunner::new(TIMEOUT).unwrap().run(parts, endpoint)
    });
    let mut peer = admit_producer(&address);
    let sink = peer.sink();
    for step in 1..=consumer::PAYLOAD_SLOTS + 1 {
        sink.send(RtiRequest::Payload {
            route: output::WIRE,
            tag: WireTag::finite(0, step as u64),
            payload: vec![1],
        })
        .unwrap();
    }
    let report = receiver.join().unwrap();
    assert!(
        matches!(
            report.failure,
            Some(FederateError::Execution(ExecutionError::Capacity { .. }))
        ),
        "{report:?}"
    );
    assert!(!report.shutdown_acknowledged);
    for row in report.enclaves.values() {
        assert!(row.cleanup_complete);
        assert!(row.effects.values().all(|effect| effect.commitments == 0));
    }
    loop {
        match peer.receive(TIMEOUT) {
            Ok(Some(RtiReply::SuppressPublication { .. })) => continue,
            Ok(Some(RtiReply::Failed { message })) => {
                assert!(message.contains("member scheduler failed"), "{message}");
                break;
            }
            other => panic!("expected peer failure, got {other:?}"),
        }
    }
    server.finish(false);
}

/// A valid frame with a malformed typed value must fail the session before Sink executes.
#[test]
fn invalid_payload_prevents_sink_execution_and_global_success() {
    let (server, consumer, connection) = controlled_producer();
    connection
        .sink()
        .send(RtiRequest::Payload {
            route: output::WIRE,
            tag: WireTag::ZERO,
            payload: vec![0x80],
        })
        .unwrap();
    assert!(consumer.finish(false).is_empty());
    server.finish(false);
}

/// Admit a consumer whose progress and final acknowledgment the test controls.
fn controlled_consumer(address: &str) -> hosted::HostedConnection {
    let mut peer = hosted::connect(
        address.parse().unwrap(),
        consumer::MEMBER,
        consumer::wire_contract(),
        TIMEOUT,
    )
    .unwrap();
    let sink = peer.sink();
    sink.send(RtiRequest::Hello {
        identity: consumer::COORDINATION_IDENTITY,
    })
    .unwrap();
    assert_eq!(peer.receive(TIMEOUT).unwrap(), Some(RtiReply::Started));
    sink.send(RtiRequest::Ready).unwrap();
    assert_eq!(peer.receive(TIMEOUT).unwrap(), Some(RtiReply::Start));
    peer
}

/// The RTI can lose a peer after the producer has already destroyed its application.
#[test]
fn peer_failure_after_cleanup_preserves_local_evidence() {
    use boomerang_hosted::{federated::FederateError, FederateRunner};
    use boomerang_runtime_types::image::{EnclaveId, ReactorIndex};
    let (server, address) = start_server();
    let endpoint = address.parse().unwrap();
    let source = std::thread::spawn(move || {
        let parts = producer::HostedParts::prepare(native_profile()).unwrap();
        FederateRunner::default().run(parts, endpoint)
    });
    let mut peer = controlled_consumer(&address);
    let sink = peer.sink();
    // A 300 ms delay beyond the 300 ms floor lets Source publish at 500 ms.
    // The marker also runs at 500 ms, but its 750 ms delivery falls outside the cutoff.
    let (floor, delay_nanos) = if cfg!(feature = "delayed") {
        (WireTag::finite(300_000_000, 0), 300_000_000)
    } else {
        (WireTag::finite(0, 1), 0)
    };
    sink.send(RtiRequest::RequestStop { delay_nanos }).unwrap();
    let mut stop = None;
    let mut publications = 0;
    loop {
        match peer.receive(TIMEOUT).unwrap().unwrap() {
            RtiReply::Payload { route, .. } => publications += u64::from(route == output::WIRE),
            RtiReply::PrepareStop => sink.send(RtiRequest::StopReady { floor }).unwrap(),
            RtiReply::CommitStop { tag } => stop = Some(tag),
            RtiReply::InputsClosed => break,
            other => panic!("unexpected reply {other:?}"),
        }
    }
    sink.send(RtiRequest::Abort {
        message: "peer failed after upstream cleanup".into(),
    })
    .unwrap();
    let report = source.join().unwrap();
    assert!(matches!(report.failure, Some(FederateError::Transport(_))));
    assert!(!report.shutdown_acknowledged);
    let tag = report.stop_tag.unwrap();
    #[cfg(feature = "delayed")]
    assert!(
        publications >= 3,
        "missing publication during delayed shutdown"
    );
    assert_eq!(
        stop,
        Some(WireTag::finite(
            tag.offset().as_nanos() as i128,
            tag.microstep()
        ))
    );
    for &id in producer::ENCLAVES {
        let execution = &report.enclaves[&EnclaveId::new(id)];
        assert!(execution.is_graceful(), "{id}");
        let expected = if id == "explicit/producer/sink" {
            publications
        } else {
            0
        };
        assert_eq!(
            execution.effects[&ReactorIndex::new(0)].commitments,
            expected
        );
    }
    server.finish(false);
}

/// Withhold all downstream progress. The source still owns an independent grant.
#[test]
fn producer_advances_without_a_consumer_completion() {
    let (server, address) = start_server();
    let producer = Process::start(
        env!("CARGO_BIN_EXE_test-federated"),
        &["producer", "--rti", &address],
    );
    let mut peer = controlled_consumer(&address);
    let sink = peer.sink();
    // In the mixed placement, only the producer's local Sink can request shutdown.
    let ticks = if cfg!(feature = "mixed") { 5 } else { 4 };
    for tick in 0..ticks {
        let offset = tick * 250_000_000;
        let mut routes = vec![input::WIRE];
        if tick == 2 {
            routes.push(consumer::explicit_2fconsumer_2faudit::route_0::WIRE);
        }
        #[cfg(not(feature = "mixed"))]
        routes.push(consumer::explicit_2fconsumer_2faudit::route_1::WIRE);
        while !routes.is_empty() {
            let Some(RtiReply::Payload { tag, route, .. }) =
                peer.receive(Duration::from_secs(2)).unwrap()
            else {
                panic!("source waited for the consumer at {offset} ns");
            };
            let delay = rti::COORDINATION_IMAGE.routes()[route].delay_nanos();
            assert_eq!(tag, WireTag::finite(offset + i128::from(delay), 0));
            let index = routes
                .iter()
                .position(|key| *key == route)
                .expect("unique expected route");
            routes.swap_remove(index);
        }
    }
    if cfg!(feature = "mixed") {
        assert_eq!(peer.receive(TIMEOUT).unwrap(), Some(RtiReply::PrepareStop));
    }
    sink.send(RtiRequest::Abort {
        message: "end of independent progress probe".into(),
    })
    .unwrap();
    producer.finish(false);
    server.finish(false);
}

/// An upstream member can finish selected work while the destination pauses.
/// All admitted values must drain before the consumer confirms cleanup.
#[test]
fn shutdown_drains_ordered_input_sent_during_stop_preparation() {
    let (server, consumer, mut peer) = controlled_producer();
    let sink = peer.sink();
    let mut decision = || loop {
        match peer.receive(TIMEOUT).unwrap().unwrap() {
            RtiReply::SuppressPublication { .. } => continue,
            reply => break reply,
        }
    };
    // With both receivers remote, Sink must request shutdown while Audit still waits for input.
    // In mixed placement the controlled producer owns Sink and requests shutdown directly.
    if cfg!(feature = "mixed") {
        sink.send(RtiRequest::RequestStop { delay_nanos: 0 })
            .unwrap();
    } else {
        sink.send(RtiRequest::Payload {
            route: output::WIRE,
            tag: WireTag::ZERO,
            payload: vec![5],
        })
        .unwrap();
        sink.send(RtiRequest::Complete { tag: WireTag::ZERO })
            .unwrap();
    }
    assert_eq!(decision(), RtiReply::PrepareStop);
    // Fill the receiving Enclave. The delayed marker shares its capacity only in mixed placement.
    let marker_slot = u64::from(cfg!(all(feature = "mixed", feature = "delayed")));
    let count = consumer::PAYLOAD_SLOTS as u64 - marker_slot;
    for value in 1..=count {
        sink.send(RtiRequest::Payload {
            route: output::WIRE,
            tag: WireTag::finite(0, value),
            payload: vec![value as u8],
        })
        .unwrap();
    }
    #[cfg(feature = "delayed")]
    sink.send(RtiRequest::Payload {
        route: consumer::explicit_2fconsumer_2faudit::route_0::WIRE,
        tag: WireTag::finite(250_000_000, 0),
        payload: vec![42],
    })
    .unwrap();
    sink.send(RtiRequest::Complete {
        tag: WireTag::finite(0, count),
    })
    .unwrap();
    sink.send(RtiRequest::StopReady {
        floor: WireTag::finite(0, count + 1),
    })
    .unwrap();
    let RtiReply::CommitStop { tag } = decision() else {
        panic!("expected a committed stop");
    };
    assert!(tag >= WireTag::finite(0, count + 1));
    #[cfg(feature = "delayed")]
    assert!(tag > WireTag::finite(250_000_000, 0));
    sink.send(RtiRequest::Stopped).unwrap();
    let reply = decision();
    if reply != RtiReply::Stopped {
        panic!(
            "unexpected stop reply {reply:?}, receiver {:?}",
            consumer.output()
        );
    }
    peer.shutdown().unwrap();
    let mut expected = String::new();
    if !cfg!(feature = "mixed") {
        expected.push_str("sink received 5 at 0 ms:0\n");
    }
    expected.extend((1..=count).map(|value| format!("sink received {value} at 0 ms:{value}\n")));
    if cfg!(feature = "delayed") {
        expected.push_str("sink received 42 at 250 ms:0\n");
    }
    let audit = count as usize * usize::from(cfg!(feature = "mixed"))
        + usize::from(cfg!(feature = "delayed"));
    expected.push_str(&format!(
        "explicit/consumer/audit: Graceful ({audit} committed effects)\n"
    ));
    if !cfg!(feature = "mixed") {
        expected.push_str(&format!(
            "explicit/consumer/sink: Graceful ({} committed effects)\n",
            count + 1
        ));
    }
    assert_eq!(consumer.finish(true), expected);
    assert_eq!(server.finish(true), "RTI stopped\n");
}

#[path = "distributed/ordered.rs"]
mod ordered;

#[cfg(not(feature = "mixed"))]
#[path = "distributed/startup.rs"]
mod startup;
