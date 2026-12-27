//! Ordered grants, cumulative completion and shutdown for independent members.

use super::{
    execution, tag_conversion::wire_tag, FederateError, FederateReport, Input, Output, Publisher,
};
use crate::NativeClock;
use boomerang_central_rti::compiled::{
    hosted::HostedConnection, CoordinationIdentity, RtiReply, RtiReplySource, RtiRequest,
    RtiRequestSink,
};
use boomerang_federated::{
    reports::{Publication, ReportState},
    WireTag,
};
use boomerang_runtime::{
    error::ExecutionError,
    execution::{
        application::{ApplicationDefinition, DefinedResources, InitializationContext},
        driver::Bindings,
        failure::DeterministicSignal,
        ingress::{IngressBinding, IngressGate},
    },
    sched::routes::PublisherBinding,
    time::Tag,
};
use boomerang_runtime_types::image::{FederateIndex, RtiRouteIndex};
use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, Instant},
};

/// Each registration owns its resources until all endpoint checks succeed.
pub(super) type Factory = Box<dyn FnOnce(&mut Session<'_>) -> Result<(), FederateError>>;

/// One admitted connection for the generated member's typed execution adapter.
pub struct Session<'a> {
    /// Shared execution identity for this member.
    pub(super) diagnostics: boomerang_runtime::diagnostics::Diagnostics,
    /// Shared deployment identity for admission and event correlation.
    pub(super) identity: CoordinationIdentity,
    /// Member selected by the compiled deployment.
    pub(super) member: FederateIndex,
    /// Member-wide endpoint validation.
    pub(super) routes: super::preflight::Preflight,
    /// Invoke factories in generated registration order.
    pub(super) factories: Vec<(&'static str, Factory)>,
    /// Enclaves registered before coordinated startup.
    pub(super) nodes: Vec<super::execution::Scheduled>,
    /// Wire key to registered Enclave index and typed input slot.
    pub(super) inbound: BTreeMap<RtiRouteIndex, (usize, usize)>,
    /// Local (Enclave, input) slots that receive values after all sources retire the tag.
    pub(super) delayed: Vec<(usize, usize)>,
    /// Common physical origin within this member.
    origin: Option<NativeClock>,
    /// Evidence retained by the runner even when this connection fails.
    pub(super) report: &'a mut FederateReport,
    /// Exclusive reader for permission and payload order.
    connection: HostedConnection,
    /// Ordered request channel for both payloads and control records.
    pub(super) sink: Arc<dyn RtiRequestSink>,
    /// The source publisher owns this state during authorized execution.
    pub(super) progress: ReportState,
    /// Entire budget for one expected reply, including intervening advice.
    timeout: Duration,
    /// Last revision allocated for a local candidate.
    revision: u64,
    /// Last finite publication actually submitted to the RTI.
    published: Option<Publication>,
    /// Accepted irrevocable authority, including extensions of a current grant.
    horizon: Option<WireTag>,
}

impl<'a> Session<'a> {
    /// Register a source or relay with a generated publisher for all outbound routes.
    pub fn source<D, B, T: 'static>(
        &mut self,
        execution: DefinedResources<D>,
        initial: Option<Tag>,
        inputs: Vec<Input<<D::Gate as IngressGate>::Value>>,
        outputs: Vec<Output<T>>,
        initialize: impl FnOnce(&InitializationContext, Publisher<T>) -> Result<B, ExecutionError>
            + 'static,
    ) -> Result<(), FederateError>
    where
        D: ApplicationDefinition,
        D::Gate: IngressGate,
        B: Bindings<()>
            + IngressBinding<<D::Gate as IngressGate>::Value>
            + PublisherBinding<Publisher = Publisher<T>>
            + 'static,
    {
        self.routes.check(
            D::schedule().enclave().routes(),
            inputs
                .iter()
                .map(Input::endpoint)
                .chain(outputs.iter().map(Output::endpoint)),
        )?;
        self.factories.push((
            D::schedule().enclave().enclave_id().as_str(),
            Box::new(move |session| {
                let profile = execution.profile();
                let publisher = Publisher::new(session, D::schedule().enclave().routes(), outputs);
                let app = execution
                    .with_diagnostics(session.diagnostics)
                    .initialize_with_bindings(
                        session.clock(profile.epoch),
                        DeterministicSignal::default(),
                        |context| initialize(context, publisher),
                    )?;
                execution::register::<D, _>(
                    session,
                    app,
                    initial,
                    inputs,
                    profile.pacing,
                    |session, app, tag| {
                        app.publisher_mut().authorize(
                            tag,
                            session.report.stop_tag,
                            &mut session.progress,
                        );
                        let result = execution::execute_tag(session, app, tag);
                        let sent = app.publisher_mut().finish(&mut session.progress)?;
                        let mut retired = result?;
                        retired.needs_completion = sent;
                        Ok(retired)
                    },
                )
            }),
        ));
        Ok(())
    }

    /// Register an input-driven destination without an outbound publisher.
    pub fn destination<D>(
        &mut self,
        execution: DefinedResources<D>,
        initial: Option<Tag>,
        inputs: Vec<Input<<D::Gate as IngressGate>::Value>>,
        initialize: impl FnOnce(&InitializationContext) -> Result<D::Bindings, ExecutionError> + 'static,
    ) -> Result<(), FederateError>
    where
        D: ApplicationDefinition,
        D::Gate: IngressGate,
        D::Bindings: IngressBinding<<D::Gate as IngressGate>::Value>,
    {
        self.routes.check(
            D::schedule().enclave().routes(),
            inputs.iter().map(Input::endpoint),
        )?;
        self.factories.push((
            D::schedule().enclave().enclave_id().as_str(),
            Box::new(move |session| {
                let profile = execution.profile();
                let app = execution.with_diagnostics(session.diagnostics).initialize(
                    session.clock(profile.epoch),
                    DeterministicSignal::default(),
                    initialize,
                )?;
                execution::register::<D, _>(
                    session,
                    app,
                    initial,
                    inputs,
                    profile.pacing,
                    execution::execute_tag,
                )
            }),
        ));
        Ok(())
    }

    /// Share the member's native clock origin across all of its machines.
    fn clock(&mut self, epoch: boomerang_runtime::time::ExecutionEpoch) -> NativeClock {
        self.origin
            .get_or_insert_with(|| NativeClock::new().bind(epoch))
            .clone()
    }

    /// Bind the request sink to this connection's reply stream.
    pub(super) fn new(
        connection: HostedConnection,
        timeout: Duration,
        report: &'a mut FederateReport,
        routes: super::preflight::Preflight,
        identity: CoordinationIdentity,
        member: FederateIndex,
    ) -> Self {
        Self {
            diagnostics: crate::diagnostics(),
            identity,
            member,
            report,
            routes,
            factories: Vec::new(),
            nodes: Vec::new(),
            inbound: BTreeMap::new(),
            delayed: Vec::new(),
            origin: None,
            sink: connection.sink(),
            connection,
            progress: ReportState::default(),
            timeout,
            revision: 0,
            published: None,
            horizon: None,
        }
    }

    /// Consume advice and stale replies in order within one deadline.
    /// A physical release uses a shorter wait. A zero wait polls pending control.
    pub(super) fn receive(
        &mut self,
        wait: Option<Duration>,
    ) -> Result<Option<RtiReply>, FederateError> {
        let deadline = Instant::now()
            .checked_add(wait.unwrap_or(self.timeout))
            .ok_or(ExecutionError::Timing)?;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let Some(reply) = self.connection.receive(remaining)? else {
                return if wait.is_some() {
                    Ok(None)
                } else {
                    Err(FederateError::Protocol("RTI reply timeout"))
                };
            };
            match reply {
                RtiReply::Failed { message } => {
                    return Err(
                        boomerang_central_rti::compiled::CentralRtiError::new(message).into(),
                    )
                }
                RtiReply::SuppressPublication { tag } => {
                    tracing::debug!(
                        target: "boomerang::coordination",
                        event = "coordination.dnet.received",
                        coordination = self.identity.bytes().as_slice(),
                        federate = self.member.as_u32(),
                        tag_kind = tag.kind_str(),
                        tag_offset_ns = tag.offset_ns(),
                        tag_microstep = tag.microstep(),
                    );
                    self.progress.advise(tag, |revision, next| {
                        let restored = Publication::new(revision, Some(next));
                        self.sink.send(restored.request())?;
                        self.published = Some(restored);
                        tracing::debug!(
                            target: "boomerang::coordination",
                            event = "coordination.publication.restored",
                            coordination = self.identity.bytes().as_slice(),
                            federate = self.member.as_u32(),
                            revision,
                            next_event_kind = next.kind_str(),
                            next_event_offset_ns = next.offset_ns(),
                            next_event_microstep = next.microstep(),
                        );
                        Ok::<_, FederateError>(())
                    })?;
                }
                RtiReply::Grant { revision, tag } => {
                    if self
                        .published
                        .is_some_and(|p| p.accepts_grant(revision, tag))
                    {
                        if self.horizon.is_none_or(|old| tag > old) {
                            tracing::debug!(target: "boomerang::coordination",
                                event = "coordination.grant.received", coordination = self.identity.bytes().as_slice(),
                                federate = self.member.as_u32(), revision, tag_kind = tag.kind_str(),
                                tag_offset_ns = tag.offset_ns(), tag_microstep = tag.microstep());
                            self.horizon = Some(tag);
                            return Ok(Some(reply));
                        }
                    } else if revision >= self.revision {
                        return Err(FederateError::Protocol(
                            "unexpected grant revision or horizon",
                        ));
                    }
                }
                _ => return Ok(Some(reply)),
            }
        }
    }

    /// Record typed admission separately from wire decoding. Omit all payload bytes.
    pub(super) fn admission(
        &self,
        route: RtiRouteIndex,
        tag: WireTag,
        result: Option<&Result<(), FederateError>>,
    ) {
        let event = match result {
            None => "coordination.payload.received",
            Some(Ok(())) => "coordination.boundary.admitted",
            Some(Err(error)) => {
                let reason = match error {
                    FederateError::Payload(_) => "decode",
                    _ => "admission",
                };
                tracing::warn!(target: "boomerang::coordination",
                    event = "coordination.boundary.rejected", coordination = self.identity.bytes().as_slice(),
                    federate = self.member.as_u32(), run=self.diagnostics.run_id(),route = route.as_u32(), reason,
                    tag_kind = tag.kind_str(), tag_offset_ns = tag.offset_ns(), tag_microstep = tag.microstep());
                return;
            }
        };
        tracing::debug!(target: "boomerang::coordination", event,
            coordination = self.identity.bytes().as_slice(), federate = self.member.as_u32(),
            run=self.diagnostics.run_id(),route = route.as_u32(), tag_kind = tag.kind_str(), tag_offset_ns = tag.offset_ns(),
            tag_microstep = tag.microstep());
    }

    /// Validate membership before invoking reactor factories.
    pub(super) fn admit(&mut self) -> Result<(), FederateError> {
        self.send(RtiRequest::Hello {
            identity: self.identity,
        })?;
        if self.receive(None)? != Some(RtiReply::Started) {
            return Err(FederateError::Protocol("expected membership confirmation"));
        }
        Ok(())
    }

    /// Acknowledge initialization before the first scheduler turn.
    pub(super) fn ready(&mut self) -> Result<(), FederateError> {
        self.send(RtiRequest::Ready)?;
        if self.receive(None)? != Some(RtiReply::Start) {
            return Err(FederateError::Protocol("expected coordinated start"));
        }
        Ok(())
    }

    /// Publish a changed candidate without waiting for a response to a covered NET.
    pub(super) fn publish(&mut self, next: Option<Tag>) -> Result<(), FederateError> {
        self.revision = self
            .revision
            .checked_add(1)
            .ok_or(ExecutionError::StaleIdentity)?;
        let tag = next.map(wire_tag);
        let suppressed =
            self.progress
                .publish(self.revision, tag, self.horizon, |revision, next_event| {
                    self.sink
                        .send(Publication::new(revision, next_event).request())
                })?;
        let revision = self.revision;
        if let Some((next, dnet)) = tag.zip(suppressed) {
            tracing::debug!(
                target: "boomerang::coordination",
                event = "coordination.publication.suppressed",
                coordination = self.identity.bytes().as_slice(),
                federate = self.member.as_u32(),
                revision,
                next_event_kind = next.kind_str(),
                next_event_offset_ns = next.offset_ns(),
                next_event_microstep = next.microstep(),
                dnet_kind = dnet.kind_str(),
                dnet_offset_ns = dnet.offset_ns(),
                dnet_microstep = dnet.microstep(),
            );
        } else {
            let next_event = tag;
            tracing::debug!(target: "boomerang::coordination",
                event = "coordination.publication.sent",
                federate = self.member.as_u32(),
                revision,
                coordination = self.identity.bytes().as_slice(),
                next_event_kind = next_event.map_or("none", WireTag::kind_str),
                next_event_offset_ns = next_event.and_then(WireTag::offset_ns),
                next_event_microstep = next_event.and_then(WireTag::microstep),
            );
            self.published = Some(Publication::new(self.revision, tag));
        }
        Ok(())
    }

    /// Withdraw any suppressed candidate before freezing this member.
    /// After commit the scheduler republishes only work below the cutoff.
    pub(super) fn pause(&mut self, floor: Tag) -> Result<(), FederateError> {
        self.progress = ReportState::default();
        self.send(RtiRequest::StopReady {
            floor: wire_tag(floor),
        })
    }

    /// A retained horizon covers later candidates without a round trip.
    pub(super) fn covers(&self, tag: Tag) -> bool {
        self.horizon.is_some_and(|horizon| wire_tag(tag) <= horizon)
    }

    /// Submit cumulative completion after retirement and ordered payload publication.
    pub(super) fn complete(&mut self, completed: Tag) -> Result<(), FederateError> {
        let tag = wire_tag(completed);
        self.send(RtiRequest::Complete { tag })?;
        tracing::debug!(target: "boomerang::coordination", event = "coordination.completion.sent",
            coordination = self.identity.bytes().as_slice(), federate = self.member.as_u32(),
            tag_kind = tag.kind_str(), tag_offset_ns = tag.offset_ns(), tag_microstep = tag.microstep());
        self.progress.completed(tag);
        Ok(())
    }

    /// Keep control and payload submission on the same reliable stream.
    pub(super) fn send(&self, request: RtiRequest) -> Result<(), FederateError> {
        Ok(self.sink.send(request)?)
    }

    /// The RTI acknowledges cleanup only after every member confirms it.
    pub(super) fn finish(&mut self) -> Result<(), FederateError> {
        self.send(RtiRequest::Stopped)?;
        loop {
            match self.receive(None)? {
                Some(RtiReply::Stopped) => break,
                Some(RtiReply::Grant { .. }) => continue,
                _ => return Err(FederateError::Protocol("expected RTI stop confirmation")),
            }
        }
        self.report.shutdown_acknowledged = true;
        tracing::debug!(target: "boomerang::coordination", event = "coordination.shutdown.completed",
            coordination = self.identity.bytes().as_slice(), federate = self.member.as_u32());
        self.connection.shutdown()?;
        Ok(())
    }

    /// Keep the original local cause if the failed channel also rejects the abort.
    pub(super) fn abort(&self, error: &FederateError) {
        let message = match error {
            FederateError::Payload(_) => "member payload decode failed",
            FederateError::Encode(_) => "member payload encode failed",
            FederateError::Execution(_) => "member scheduler failed",
            FederateError::Protocol(_) => "member protocol failed",
            FederateError::Panic(_) => "member panic",
            _ => "member execution failed",
        };
        tracing::error!(target: "boomerang::coordination", event = "coordination.failure.first",
            coordination = self.identity.bytes().as_slice(), federate = self.member.as_u32(), reason = message);
        let _ = self.sink.send(RtiRequest::Abort {
            message: message.to_string(),
        });
    }
}
