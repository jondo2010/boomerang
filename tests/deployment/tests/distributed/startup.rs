//! Inject failures through the public adapter while retaining the compiled routes and real TCP peers.
use super::{consumer, native_profile, producer, start_server, TIMEOUT};
use boomerang_federated::wire::PayloadError;
use boomerang_hosted::{
    federated::{FederateError, Output, PreparedFederate, Session, WireContract},
    FederateRunner, NativeLeaseStorage,
};
use boomerang_runtime::time::Tag;
use boomerang_runtime_types::image::FederateIndex;
use producer::{explicit_2fproducer_2fsecond as marker, explicit_2fproducer_2fsource as source};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

/// Match the storage policy of the generated producer.
type Leases = NativeLeaseStorage<{ producer::PAYLOAD_SLOTS }>;

/// Register the generated Enclaves with a failing source encoder.
struct Producer<const REVERSED: bool> {
    /// Preserve the compiler-selected machines and callback storage.
    parts: producer::HostedParts,
    /// Record any initialization before member-wide validation.
    initialized: Arc<AtomicUsize>,
}

impl<const REVERSED: bool> PreparedFederate for Producer<REVERSED> {
    const MEMBER: FederateIndex = producer::MEMBER;
    const ENCLAVES: &'static [&'static str] = if REVERSED {
        &[producer::ENCLAVES[1], producer::ENCLAVES[0]]
    } else {
        producer::ENCLAVES
    };

    fn contract() -> WireContract<'static> {
        producer::wire_contract()
    }

    fn initialize(self, session: &mut Session<'_>) -> Result<(), FederateError> {
        let first = self.parts.explicit_2fproducer_2fsecond;
        let second = self.parts.explicit_2fproducer_2fsource;
        let epoch = first.execution.profile().epoch;
        let marker_pools = marker::LeasePools::<Leases>::prepare(epoch)?;
        let source_pools = source::LeasePools::<Leases>::prepare(epoch)?;
        let initialized = self.initialized;
        session.source(
            first.execution,
            Some(Tag::new(std::time::Duration::from_millis(500), 0)),
            vec![],
            vec![Output::new(
                marker::route_0::LOCAL,
                marker::route_0::WIRE,
                |_, _, _| unreachable!("source fails first"),
            )],
            move |context, publisher| {
                initialized.fetch_add(1, Ordering::SeqCst);
                Ok(first
                    .bindings
                    .try_initialize(context, Default::default(), marker_pools)?
                    .with_publisher(publisher))
            },
        )?;
        let reject = |_, _: &source::Payload<Leases>, _: &mut [u8]| {
            Err(FederateError::Payload(PayloadError::Oversize))
        };
        session.source(
            second.execution,
            Some(Tag::ZERO),
            vec![],
            vec![
                Output::new(source::route_0::LOCAL, source::route_0::WIRE, reject),
                Output::new(source::route_1::LOCAL, source::route_1::WIRE, reject),
            ],
            move |context, publisher| {
                Ok(second
                    .bindings
                    .try_initialize(context, Default::default(), source_pools)?
                    .with_publisher(publisher))
            },
        )
    }
}

/// A roster mismatch must prevent construction. A later codec failure must release the waiting receiver.
#[test]
fn member_failures_wake_the_receiver() {
    fn run<const REVERSED: bool>() {
        let (server, address) = start_server();
        let endpoint = address.parse().unwrap();
        let receiver = std::thread::spawn(move || {
            let parts = consumer::HostedParts::prepare(native_profile()).unwrap();
            FederateRunner::new(TIMEOUT).unwrap().run(parts, endpoint)
        });
        let initialized = Arc::new(AtomicUsize::new(0));
        let parts = Producer::<REVERSED> {
            parts: producer::HostedParts::prepare(native_profile()).unwrap(),
            initialized: initialized.clone(),
        };
        let (report, records) = super::ordered::capture_member(parts, endpoint);
        let peer = receiver.join().unwrap();
        server.finish(false);
        if REVERSED {
            assert_eq!(initialized.load(Ordering::SeqCst), 0);
            assert!(
                matches!(
                    report.failure,
                    Some(FederateError::Protocol("incomplete member registration"))
                ),
                "{report:?}"
            );
        } else {
            assert_eq!(initialized.load(Ordering::SeqCst), 1);
            assert!(
                matches!(
                    report.failure,
                    Some(FederateError::Encode(PayloadError::Oversize))
                ),
                "{report:?}"
            );
        }
        let reason = if REVERSED {
            "member protocol failed"
        } else {
            "member payload encode failed"
        };
        assert!(
            matches!(peer.failure.as_ref(), Some(FederateError::Transport(error)) if error.to_string().contains(reason)),
            "{peer:?}"
        );
        let fields = || {
            records
                .iter()
                .filter(|r| r.metadata.target() == "boomerang::coordination")
                .flat_map(|record| &record.fields)
        };
        let count = |event: &str| {
            fields()
                .filter(|field| {
                    field.name == "event"
                        && field.value == tracing_bounded::Value::Str(event.into())
                })
                .count()
        };
        assert_eq!(count("coordination.failure.first"), 1);
        assert_eq!(count("coordination.codec.encoded"), 0);
        assert_eq!(count("coordination.payload.sent"), 0);
        assert!(fields()
            .filter(|f| f.name == "reason")
            .all(|f| f.value == tracing_bounded::Value::Str(reason.into())));
        assert!(!peer.shutdown_acknowledged);
        assert!(peer
            .enclaves
            .values()
            .all(|row| row.effects.values().all(|effect| effect.commitments == 0)));
    }
    run::<true>();
    run::<false>();
}
