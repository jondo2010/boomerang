//! Control the grant stream independently of RTI policy. Exercise real TCP framing,
//! generated decoders, the retained scheduler and bounded trace correlation.
use super::{consumer, input, native_profile, producer, RtiReply, WireTag, TIMEOUT};
use boomerang_federated::wire::{self, Message};
use boomerang_hosted::{federated::FederateError, FederateRunner};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use tracing_bounded::{BoundedSubscriber, Config, Value};
use tracing_subscriber::layer::SubscriberExt;

/// Capture the member thread alone. The transport conformance test covers the TCP worker.
/// Concurrent writes can drop events in a bounded subscriber.
pub(super) fn capture_member(
    parts: impl boomerang_hosted::federated::PreparedFederate,
    address: std::net::SocketAddr,
) -> (
    boomerang_hosted::FederateReport,
    Vec<tracing_bounded::Record>,
) {
    // With one dispatcher, tracing caches the first emitting thread’s interest globally.
    // Register the untraced case too so parallel peers cannot disable member events.
    let _untraced = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::new());
    let (subscriber, capture) = BoundedSubscriber::new(Config {
        level: tracing::level_filters::LevelFilter::TRACE,
        records: 256,
        targets: &[
            "boomerang::coordination",
            "boomerang::reaction",
            "boomerang::runtime",
        ],
        ..Config::default()
    })
    .unwrap();
    let member = std::thread::current().id();
    let subscriber = subscriber.with(tracing_subscriber::filter::dynamic_filter_fn(
        move |_, _| std::thread::current().id() == member,
    ));
    let report = tracing::subscriber::with_default(subscriber, || {
        let _guard = capture.prepare_current_thread().unwrap();
        FederateRunner::new(TIMEOUT).unwrap().run(parts, address)
    });
    let loss = capture.loss();
    assert_eq!(loss.contention.value, 0);
    assert_eq!(loss.overwritten_records.value, 0);
    assert_eq!(capture.lifecycle_loss().producer_admission.value, 0);
    assert_eq!(loss.invalid_context.value, 0);
    assert_eq!(loss.unsupported_value.value, 0);
    assert_eq!(loss.field_limit.value, 0);
    assert_eq!(loss.byte_limit.value, 0);
    (report, capture.snapshot())
}

fn field<'a>(record: &'a tracing_bounded::Record, name: &str) -> &'a Value {
    &record
        .fields
        .iter()
        .find(|f| f.name == name)
        .unwrap_or_else(|| panic!("missing {name} in {record:?}"))
        .value
}

fn event_is(record: &tracing_bounded::Record, name: &str) -> bool {
    matches!(field(record,"event"),Value::Str(event) if event==name)
}

fn same_tag(left: &tracing_bounded::Record, right: &tracing_bounded::Record) -> bool {
    let offset = |record: &tracing_bounded::Record| match field(record, "tag_offset_ns") {
        Value::I128(ns) => u128::try_from(*ns).unwrap(),
        Value::U128(ns) => *ns,
        other => panic!("{other:?}"),
    };
    offset(left) == offset(right) && field(left, "tag_microstep") == field(right, "tag_microstep")
}

/// Read one canonical frame without consuming the next request.
fn frame(socket: &mut TcpStream) -> Vec<u8> {
    let mut bytes = vec![0; wire::FRAME_PREFIX_BYTES];
    socket.read_exact(&mut bytes).unwrap();
    bytes.resize(wire::frame_length(&bytes).unwrap().unwrap(), 0);
    socket
        .read_exact(&mut bytes[wire::FRAME_PREFIX_BYTES..])
        .unwrap();
    bytes
}

/// Each scenario changes one part of the ordered stream.
#[derive(Clone, Copy, PartialEq)]
enum Scenario {
    /// One horizon with normal next-event reports.
    Normal,
    /// A network publication tightens earlier downstream advice.
    Outbound,
    /// Advice covers the second candidate.
    Suppress,
    /// The RTI tightens its advice before the second physical release.
    Restore,
    /// Invalid typed bytes immediately precede a grant.
    Malformed,
}

/// Keep the server open until the client confirms cleanup or aborts.
fn serve(listener: TcpListener, scenario: Scenario) {
    let malformed = scenario == Scenario::Malformed;
    let suppress = matches!(scenario, Scenario::Suppress | Scenario::Restore);
    let (mut socket, _) = listener.accept().unwrap();
    socket.set_read_timeout(Some(TIMEOUT)).unwrap();
    let (contract, member) = if scenario == Scenario::Outbound {
        (producer::wire_contract(), producer::MEMBER)
    } else {
        (consumer::wire_contract(), consumer::MEMBER)
    };
    let mut session = wire::Session::new(&contract, member).unwrap();
    let hello = frame(&mut socket);
    session.accept_handshake(&hello).unwrap();
    socket.write_all(&hello).unwrap();
    let mut scratch = vec![0; wire::MAX_FRAME_BYTES];
    let mut send = |socket: &mut TcpStream,
                    session: &mut wire::Session<'_, '_, _, _, _>,
                    replies: &[RtiReply]| {
        let mut batch = Vec::new();
        for reply in replies {
            let n = session
                .encode(&Message::Reply(reply.borrowed()), &mut scratch)
                .unwrap();
            batch.extend_from_slice(&scratch[..n]);
        }
        socket.write_all(&batch).unwrap();
    };
    send(&mut socket, &mut session, &[RtiReply::Started]);
    let first = WireTag::finite(1_000_000, 0);
    // Keep the second event outside the test deadline when the peer withdraws advice.
    let last = if scenario == Scenario::Restore {
        WireTag::finite(3_600_000_000_000, 0)
    } else {
        WireTag::finite(2_000_000, 0)
    };
    let mut sent = false;
    let mut completed = Vec::new();
    let mut publications = Vec::new();
    loop {
        let bytes = frame(&mut socket);
        let Message::Request(request) = session.decode(&bytes).unwrap() else {
            panic!("expected request")
        };
        use wire::Request;
        match request {
            Request::Publish {
                revision: 1,
                next_event: Some(WireTag::ZERO),
            } if scenario == Scenario::Outbound => {
                let horizon = WireTag::finite(1_000_000_000, 0);
                send(
                    &mut socket,
                    &mut session,
                    &[
                        RtiReply::SuppressPublication { tag: horizon },
                        RtiReply::Grant {
                            revision: 1,
                            tag: horizon,
                        },
                    ],
                );
            }
            Request::Payload { tag, .. } if scenario == Scenario::Outbound => {
                assert_eq!(tag, WireTag::ZERO);
                sent = true;
            }
            Request::Publish {
                revision: 2,
                next_event: Some(tag),
            } if scenario == Scenario::Outbound => {
                assert!(sent);
                assert_eq!(completed, [WireTag::ZERO]);
                assert_eq!(tag, WireTag::finite(250_000_000, 0));
                send(
                    &mut socket,
                    &mut session,
                    &[RtiReply::Failed {
                        message: "end of outbound probe".into(),
                    }],
                );
                return;
            }
            Request::Ready => send(&mut socket, &mut session, &[RtiReply::Start]),
            Request::Publish {
                revision: 1,
                next_event: None,
            } => {
                // Wait for the first admission before sending more data.
                send(
                    &mut socket,
                    &mut session,
                    &[RtiReply::Payload {
                        route: input::WIRE,
                        tag: first,
                        payload: vec![41],
                    }],
                );
            }
            Request::Publish {
                revision: 2,
                next_event: Some(tag),
            } => {
                assert_eq!(tag, first);
                publications.push(tag);
                let mut replies = vec![RtiReply::Payload {
                    route: input::WIRE,
                    tag: last,
                    // Both placements use Sink for this route. Value 5 requests shutdown.
                    payload: vec![if malformed { 0x80 } else { 5 }],
                }];
                if suppress {
                    replies.push(RtiReply::SuppressPublication { tag: last });
                }
                replies.push(RtiReply::Grant {
                    revision: 2,
                    tag: last,
                });
                send(&mut socket, &mut session, &replies);
            }
            Request::Publish {
                next_event: Some(tag),
                revision,
            } => {
                publications.push(tag);
                if scenario == Scenario::Restore && tag == last {
                    assert_eq!(revision, 3);
                    assert_eq!(completed, [first]);
                    send(
                        &mut socket,
                        &mut session,
                        &[RtiReply::Failed {
                            message: "end of restoration probe".into(),
                        }],
                    );
                    return;
                }
            }
            Request::Publish {
                next_event: None, ..
            } => (),
            Request::Complete { tag } => {
                completed.push(tag);
                if scenario == Scenario::Restore {
                    send(
                        &mut socket,
                        &mut session,
                        &[RtiReply::SuppressPublication { tag: first }],
                    );
                }
            }
            Request::RequestStop { delay_nanos: 0 } => {
                assert_eq!(completed, [first, last]);
                send(&mut socket, &mut session, &[RtiReply::PrepareStop]);
            }
            Request::StopReady { floor } => send(
                &mut socket,
                &mut session,
                &[RtiReply::CommitStop { tag: floor }, RtiReply::InputsClosed],
            ),
            Request::Stopped => {
                assert!(!malformed);
                assert_eq!(completed, [first, last]);
                assert_eq!(
                    publications,
                    if suppress {
                        vec![first]
                    } else {
                        vec![first, last]
                    }
                );
                send(&mut socket, &mut session, &[RtiReply::Stopped]);
                return;
            }
            Request::Abort { message } => {
                assert!(malformed, "{message}");
                assert!(message.contains("decode"), "{message}");
                assert!(completed.is_empty());
                return;
            }
            other => panic!("unexpected request {other:?}"),
        }
    }
}

/// One grant covers two values. Tight advice changes traffic only.
/// A failed second decode must prevent even the first value from executing.
#[test]
fn ordered_admission_precedes_authority() {
    for scenario in [
        Scenario::Normal,
        Scenario::Suppress,
        Scenario::Restore,
        Scenario::Malformed,
    ] {
        let malformed = scenario == Scenario::Malformed;
        let suppress = matches!(scenario, Scenario::Suppress | Scenario::Restore);
        let parts = consumer::HostedParts::prepare(native_profile()).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || serve(listener, scenario));
        let (report, records) = capture_member(parts, address);
        server.join().unwrap();
        for record in &records {
            assert!(record.fields.iter().all(|f| f.name != "payload"));
            if record.metadata.target() != "boomerang::coordination" {
                continue;
            }
            let has = |name, value| {
                record
                    .fields
                    .iter()
                    .any(|f| f.name == name && f.value == value)
            };
            assert!(has(
                "coordination",
                Value::Bytes(consumer::COORDINATION_IDENTITY.bytes().to_vec())
            ));
            assert!(has(
                "federate",
                Value::U64(consumer::MEMBER.as_u32().into())
            ));
            if has("event", Value::Str("coordination.boundary.rejected".into())) {
                assert!(has("reason", Value::Str("decode".into())));
            }
            if has(
                "event",
                Value::Str("coordination.publication.restored".into()),
            ) {
                assert!(has("revision", Value::U64(3)));
            }
        }
        let events: Vec<_> = records
            .iter()
            .filter_map(|record| {
                record.fields.iter().find_map(|field| match &field.value {
                    Value::Str(event) if field.name == "event" => Some(event.as_str()),
                    _ => None,
                })
            })
            .collect();
        let count = |name| events.iter().filter(|event| **event == name).count();
        assert_eq!(count("coordination.payload.received"), 2, "{events:?}");
        assert_eq!(
            count("coordination.publication.suppressed"),
            usize::from(suppress)
        );
        assert_eq!(
            count("coordination.grant.received"),
            usize::from(!malformed)
        );
        let commitments: u64 = report
            .enclaves
            .values()
            .flat_map(|row| row.effects.values())
            .map(|effect| effect.commitments)
            .sum();
        assert_eq!(
            count("coordination.reaction.started"),
            count("coordination.reaction.finished")
        );
        assert_eq!(
            count("coordination.shutdown.completed"),
            usize::from(report.shutdown_acknowledged)
        );
        assert_eq!(
            count("coordination.shutdown.requested"),
            usize::from(report.shutdown_acknowledged)
        );
        if malformed {
            assert_eq!(count("coordination.reaction.started"), 0);
            assert!(
                matches!(report.failure, Some(FederateError::Payload(_))),
                "{report:?}"
            );
            assert_eq!(commitments, 0);
            assert_eq!(count("coordination.boundary.rejected"), 1);
        } else if scenario == Scenario::Restore {
            assert_eq!(count("coordination.publication.restored"), 1);
            assert_eq!(commitments, 1);
            assert!(matches!(report.failure, Some(FederateError::Transport(_))));
        } else {
            assert!(report.shutdown_acknowledged, "{report:?}");
            assert_eq!(commitments, 2);
            assert_eq!(count("coordination.boundary.admitted"), 2);
            for admitted in records
                .iter()
                .filter(|r| event_is(r, "coordination.boundary.admitted"))
            {
                let bound = records
                    .iter()
                    .find(|r| {
                        event_is(r, "coordination.input.bound")
                            && field(admitted, "route") == field(r, "route")
                    })
                    .unwrap();
                let delivered = records
                    .iter()
                    .find(|r| {
                        event_is(r, "delivery")
                            && field(r, "kind") == &Value::Str("route".into())
                            && field(r, "key") == field(bound, "local_route")
                            && field(r, "enclave") == field(bound, "enclave")
                            && same_tag(admitted, r)
                    })
                    .expect("admitted payload reaches its local route");
                assert_eq!(field(bound, "run"), field(delivered, "run"));
                assert!(records.iter().any(|r| event_is(r, "enter")
                    && field(r, "run") == field(delivered, "run")
                    && field(r, "enclave") == field(delivered, "enclave")
                    && same_tag(delivered, r)));
            }
            let started = events
                .iter()
                .position(|e| *e == "coordination.reaction.started")
                .unwrap();
            let finished = events
                .iter()
                .position(|e| *e == "coordination.reaction.finished")
                .unwrap();
            let complete = events
                .iter()
                .position(|e| *e == "coordination.completion.sent")
                .unwrap();
            assert!(started < finished && finished < complete);
            let grant = events
                .iter()
                .position(|e| *e == "coordination.grant.received")
                .unwrap();
            assert!(grant < started);
            assert_eq!(
                events[..grant]
                    .iter()
                    .filter(|e| **e == "coordination.boundary.admitted")
                    .count(),
                2
            );
        }
    }
}

/// The grant covers the next tick. The first payload invalidates suppression
/// before the publisher returns reporting authority to the scheduler.
#[test]
fn outbound_payload_tightens_advice_before_the_next_tick() {
    use boomerang_central_rti::compiled::CentralRtiError;
    let parts = producer::HostedParts::prepare(native_profile()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || serve(listener, Scenario::Outbound));
    let (report, records) = capture_member(parts, address);
    server.join().unwrap();
    let position = |event: &str| {
        records
            .iter()
            .position(|record| {
                record
                    .fields
                    .iter()
                    .any(|f| f.name == "event" && f.value == Value::Str(event.into()))
            })
            .unwrap_or_else(|| panic!("missing {event}"))
    };
    let encoded = position("coordination.codec.encoded");
    let sent = position("coordination.payload.sent");
    let ticket = &records[position("route")];
    assert_eq!(field(ticket, "run"), field(&records[encoded], "run"));
    assert_eq!(field(ticket, "run"), field(&records[sent], "run"));
    assert_eq!(
        field(ticket, "sequence"),
        field(&records[encoded], "sequence")
    );
    assert_eq!(
        field(ticket, "local_route"),
        field(&records[encoded], "local_route")
    );
    assert_eq!(
        field(&records[encoded], "route"),
        field(&records[sent], "route")
    );
    assert!(same_tag(ticket, &records[sent]));
    assert!(position("coordination.reaction.started") < encoded);
    assert!(encoded < sent && sent < position("coordination.completion.sent"));
    let fields = &records[sent].fields;
    assert!(fields.iter().any(|f| f.name == "coordination"
        && f.value == Value::Bytes(producer::COORDINATION_IDENTITY.bytes().to_vec())));
    assert!(fields
        .iter()
        .any(|f| f.name == "federate" && f.value == Value::U64(producer::MEMBER.as_u32().into())));
    assert!(fields.iter().all(|f| matches!(
        f.name,
        "event"
            | "coordination"
            | "federate"
            | "run"
            | "route"
            | "tag_kind"
            | "tag_offset_ns"
            | "tag_microstep"
    )));
    assert!(
        matches!(report.failure.as_ref(), Some(FederateError::Transport(
        CentralRtiError::Coordination(message))) if message == "end of outbound probe"),
        "{report:?}"
    );
}
