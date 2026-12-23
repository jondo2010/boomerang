//! A source binding owns publication authority for one scheduler tag at a time.

use super::{tag_conversion::wire_tag, FederateError};
use boomerang_central_rti::compiled::{RtiRequest, RtiRequestSink};
use boomerang_federated::{reports::ReportState, wire::MAX_PAYLOAD_BYTES};
use boomerang_runtime::{
    error::ExecutionError,
    execution::timing::Clock,
    sched::routes::{logical_tag, RoutePublication, RoutePublicationKind, RoutePublisher},
    time::Tag,
};
use boomerang_runtime_types::image::{PortIndex, RouteImage, RouteIndex, RtiRouteIndex};
use std::{collections::BTreeMap, sync::Arc};
use tinymap::TinyMapRef;

/// The generated endpoint selects the concrete lease and codec for the source port.
pub(super) type Encoder<T> = fn(PortIndex, &T, &mut [u8]) -> Result<usize, FederateError>;

/// Transfer a retained lease and its destination tag to a local Enclave.
type Transfer<T> = Box<dyn Fn(Tag, PortIndex, &T) -> Result<(), ExecutionError>>;

/// The compiler selects a transport for each endpoint.
enum Destination<T> {
    /// Encode values only at a process boundary.
    Network {
        /// RTI route key.
        wire: RtiRouteIndex,
        /// Generated encoder.
        encode: Encoder<T>,
    },
    /// Keep the original backing for a local delivery.
    Local(#[doc = "Typed lease transfer."] Transfer<T>),
}

/// One compiler-selected outbound route.
pub struct Output<T> {
    /// Key in this Enclave's scheduler.
    local: RouteIndex,
    /// Transport selected by placement.
    destination: Destination<T>,
    /// Prevent a second publication on this route at the same tag.
    last: Option<Tag>,
}

impl<T> Output<T> {
    /// Expose only the route identity for registration checks.
    pub(super) fn endpoint(&self) -> super::preflight::Endpoint {
        let wire = match self.destination {
            Destination::Network { wire, .. } => Some(wire),
            Destination::Local(_) => None,
        };
        (
            self.local,
            boomerang_runtime_types::image::RouteDirection::Outbound,
            wire,
        )
    }

    /// Bind a typed local transfer without a wire identity.
    pub(super) fn local(local: RouteIndex, transfer: Transfer<T>) -> Self {
        Self {
            local,
            destination: Destination::Local(transfer),
            last: None,
        }
    }

    /// Pair a scheduler route with its generated wire endpoint.
    pub fn new(local: RouteIndex, wire: RtiRouteIndex, encode: Encoder<T>) -> Self {
        Self {
            local,
            destination: Destination::Network { wire, encode },
            last: None,
        }
    }
}

/// One active execution tag can publish on several independent routes.
#[derive(Default)]
enum Authority {
    /// No active execution tag.
    #[default]
    Idle,
    /// Reporting authority for every route of this Enclave.
    Active {
        /// Exact execution tag covered by the grant.
        tag: Tag,
        /// During shutdown only destination tags below this boundary can enter the stream.
        cutoff: Option<Tag>,
        /// Downstream reporting state in channel order.
        reports: ReportState,
        /// At least one payload reached the ordered stream.
        sent: bool,
    },
    /// Original cause behind a generic scheduler publication error.
    Failed(#[doc = "Encoder or transport failure."] FederateError),
}

/// The generated source owns this adapter until all publication tickets retire.
pub struct Publisher<T> {
    /// Member-local diagnostic identity.
    run: Option<u64>,
    /// The source member owns all encoders in this publisher.
    member: boomerang_runtime_types::image::FederateIndex,
    /// Coordination fingerprint shared by the wire endpoints.
    identity: boomerang_central_rti::compiled::CoordinationIdentity,
    /// Payloads enter the same ordered channel as session control records.
    sink: Arc<dyn RtiRequestSink>,
    /// The machine transforms each source tag using these same compiled routes.
    image: TinyMapRef<'static, RouteIndex, RouteImage<'static>>,
    /// Per-route identity and encoding.
    routes: BTreeMap<RouteIndex, Output<T>>,
    /// Authority shared by this tag's publications.
    authority: Authority,
}

impl<T> Publisher<T> {
    /// Bind all source routes to the member's ordered request channel.
    pub(super) fn new(
        session: &super::Session<'_>,
        image: TinyMapRef<'static, RouteIndex, RouteImage<'static>>,
        routes: Vec<Output<T>>,
    ) -> Self {
        Self {
            run: session.diagnostics.run_id(),
            sink: session.sink.clone(),
            member: session.member,
            identity: session.identity,
            image,
            routes: routes
                .into_iter()
                .map(|output| (output.local, output))
                .collect(),
            authority: Authority::Idle,
        }
    }

    /// Transfer reporting authority to the publisher until the scheduler returns.
    pub(super) fn authorize(&mut self, tag: Tag, cutoff: Option<Tag>, reports: &mut ReportState) {
        self.authority = Authority::Active {
            sent: false,
            tag,
            cutoff,
            reports: std::mem::take(reports),
        };
    }

    /// Restore reporting authority and indicate whether the channel accepted a payload.
    pub(super) fn finish(&mut self, reports: &mut ReportState) -> Result<bool, FederateError> {
        let (state, sent) = match std::mem::take(&mut self.authority) {
            Authority::Active { reports, sent, .. } => (reports, sent),
            Authority::Failed(error) => return Err(error),
            Authority::Idle => return Err(ExecutionError::Timing.into()),
        };
        *reports = state;
        Ok(sent)
    }
}

impl<T> RoutePublisher<T> for Publisher<T> {
    fn publish<'a, C: Clock>(
        &mut self,
        ticket: RoutePublication,
        current: impl FnOnce(PortIndex) -> Result<&'a T, ExecutionError>,
        _: &mut C,
    ) -> Result<(), ExecutionError>
    where
        T: 'a,
    {
        let route = self
            .routes
            .get_mut(&ticket.route())
            .ok_or(ExecutionError::StaleIdentity)?;
        // Ordered NET and LTC records carry logical progress on the channel.
        if let RoutePublicationKind::Payload { port, tag } = ticket.kind() {
            let tag = tag.ok_or(ExecutionError::Timing)?;
            let Authority::Active {
                sent,
                tag: source,
                cutoff,
                reports,
            } = &mut self.authority
            else {
                return Err(ExecutionError::Timing);
            };
            // The ticket already carries the destination tag. Validate it against the source grant.
            let delay = self.image[ticket.route()].delay_nanos();
            if logical_tag(*source, delay)? != tag || route.last.is_some_and(|last| last >= tag) {
                return Err(ExecutionError::Timing);
            }
            // Work below the cutoff can produce a delayed event outside the run.
            if cutoff.is_some_and(|stop| tag >= stop) {
                return Ok(());
            }
            let value = current(port)?;
            let (wire, encode) = match &route.destination {
                Destination::Local(transfer) => {
                    transfer(tag, port, value)?;
                    route.last = Some(tag);
                    return Ok(());
                }
                Destination::Network { wire, encode } => (*wire, *encode),
            };
            let destination = wire_tag(tag);
            let result = encode_payload(encode, port, value).map_err(|error| match error {
                FederateError::Payload(cause) => FederateError::Encode(cause),
                other => other,
            }).and_then(|payload| {
                tracing::debug!(target: "boomerang::coordination", event = "coordination.codec.encoded",
                    coordination = self.identity.bytes().as_slice(), federate = self.member.as_u32(),run=self.run,
                    local_route = ticket.route().as_u32(), route = wire.as_u32(),sequence=ticket.sequence(),
                    tag_offset_ns=destination.offset_ns(),tag_microstep=destination.microstep());
                reports.before_payload(destination);
                self.sink.send(RtiRequest::Payload {
                    route: wire,
                    tag: destination,
                    payload,
                })?;
                tracing::debug!(target: "boomerang::coordination", event = "coordination.payload.sent",
                    coordination = self.identity.bytes().as_slice(), federate = self.member.as_u32(),run=self.run,
                    route = wire.as_u32(), tag_kind = destination.kind_str(),
                    tag_offset_ns = destination.offset_ns(), tag_microstep = destination.microstep());
                Ok(())
            });
            if let Err(error) = result {
                let failure = match &error {
                    FederateError::Transport(_) => ExecutionError::Platform,
                    _ => ExecutionError::Invocation,
                };
                self.authority = Authority::Failed(error);
                return Err(failure);
            }
            route.last = Some(tag);
            *sent = true;
        }
        Ok(())
    }
}

/// Reserve a full frame only when the encoded value exceeds scalar storage.
fn encode_payload<T>(
    encode: Encoder<T>,
    port: PortIndex,
    value: &T,
) -> Result<Vec<u8>, FederateError> {
    let mut payload = vec![0; 32];
    let length = match encode(port, value, &mut payload) {
        Err(FederateError::Payload(boomerang_federated::wire::PayloadError::Storage)) => {
            payload.resize(MAX_PAYLOAD_BYTES, 0);
            encode(port, value, &mut payload)?
        }
        result => result?,
    };
    payload.truncate(length);
    Ok(payload)
}
