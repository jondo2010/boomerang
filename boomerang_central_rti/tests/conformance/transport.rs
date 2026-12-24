//! Real TCP worker capture with the shared compiler image.
use super::*;

/// Native output must retain correlation without Debug fields or unprepared workers.
#[test]
fn bounded_capture_prepares_hosted_transport_worker() {
    if !trace::run_trace_test() {
        return;
    }
    use boomerang_central_rti::compiled::{hosted, RtiReplySource};
    use boomerang_federated::wire::Contract;
    let timeout = std::time::Duration::from_secs(3);
    let contract = || {
        Contract::new(
            IDENTITY,
            [3; 32],
            TinyMapRef::from_slice(&MEMBER_NAMES),
            TinyMapRef::from_slice(&RTI_ROUTES),
            |route: &RtiRouteImage<'_>| (route.source(), route.target()),
        )
    };
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let view = RtiImageView::new(RTI_IMAGE, IdentityTable::from_slice(&MEMBER_NAMES)).unwrap();
    let rti = CompiledRti::from_image(view, IDENTITY).unwrap();
    let server = std::thread::spawn(move || {
        hosted::Server::new(listener, rti, contract(), timeout)
            .unwrap()
            .serve()
    });

    let (subscriber, capture) = tracing_bounded::BoundedSubscriber::new(tracing_bounded::Config {
        level: tracing::level_filters::LevelFilter::DEBUG,
        targets: &["boomerang::coordination"],
        ..Default::default()
    })
    .unwrap();
    let (mut source, mut sink) = tracing::subscriber::with_default(subscriber, || {
        let _producer = capture.prepare_current_thread().unwrap();
        let sink = hosted::connect(address, MEMBERS[1], contract(), timeout).unwrap();
        let source = hosted::connect(address, MEMBERS[0], contract(), timeout).unwrap();
        (source, sink)
    });
    for connection in [&source, &sink] {
        connection
            .sink()
            .send(RtiRequest::Hello { identity: IDENTITY })
            .unwrap();
    }
    for connection in [&mut source, &mut sink] {
        assert!(matches!(
            connection.receive(timeout).unwrap(),
            Some(RtiReply::Started)
        ));
    }
    source
        .sink()
        .send(RtiRequest::Publish {
            revision: 1,
            next_event: Some(WireTag::ZERO),
        })
        .unwrap();
    while !matches!(
        source
            .receive(timeout)
            .unwrap()
            .expect("grant before deadline"),
        RtiReply::Grant { .. }
    ) {}
    source
        .sink()
        .send(RtiRequest::Payload {
            route: RtiRouteIndex::new(0),
            tag: WireTag::finite(1_000_000, 0),
            payload: vec![42],
        })
        .unwrap();
    loop {
        if let RtiReply::Payload {
            payload,
            tag,
            route,
        } = sink
            .receive(timeout)
            .unwrap()
            .expect("payload before deadline")
        {
            assert_eq!(payload, [42]);
            assert_eq!(tag, WireTag::finite(1_000_000, 0));
            assert_eq!(route, RtiRouteIndex::new(0));
            break;
        }
    }
    source
        .sink()
        .send(RtiRequest::Abort {
            message: "test complete".into(),
        })
        .unwrap();
    drop(source);
    loop {
        match sink
            .receive(timeout)
            .unwrap()
            .expect("abort before deadline")
        {
            RtiReply::Failed { message } => {
                assert!(message.contains("test complete"));
                break;
            }
            RtiReply::Grant { .. } | RtiReply::SuppressPublication { .. } => continue,
            reply => panic!("unexpected reply after payload: {reply:?}"),
        }
    }
    assert!(server
        .join()
        .unwrap()
        .unwrap_err()
        .to_string()
        .contains("test complete"));
    drop(sink);
    let records = capture.snapshot();
    let loss = capture.loss();
    assert_eq!(records.len(), 2, "{loss:?}");
    for (event, member) in [
        ("coordination.transport.encoded", 0),
        ("coordination.transport.decoded", 1),
    ] {
        let record = records
            .iter()
            .find(|record| {
                record.fields.iter().any(|field| {
                    field.name == "event"
                        && field.value == tracing_bounded::Value::Str(event.into())
                })
            })
            .expect("missing transport event");
        assert!(record
            .fields
            .iter()
            .any(|field| field.name == "coordination"
                && field.value == tracing_bounded::Value::Bytes(vec![7; 32])));
        assert!(record
            .fields
            .iter()
            .any(|field| field.name == "federate"
                && field.value == tracing_bounded::Value::U64(member)));
    }
    assert_eq!(loss.invalid_context.value, 0);
    assert_eq!(loss.unsupported_value.value, 0);
    assert_eq!(capture.lifecycle_loss().producer_admission.value, 0);
    assert_eq!(loss.field_limit.value, 0);
    assert_eq!(loss.byte_limit.value, 0);
}
