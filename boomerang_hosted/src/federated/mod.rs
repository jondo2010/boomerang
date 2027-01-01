//! Hosted execution of generated Federates over one ordered TCP connection per member.
//!
//! Each member runs its Enclaves sequentially within a shared grant.
//! Each Enclave needs at least one logical route. Local and network routes support positive delay.
//! Each route carries at most one value per destination tag.
//! Each local cycle and each cycle between Federates needs positive total delay.
//! Local routes retain typed leases. Only network routes use the RTI stream.
//! Use `CompiledRti::coordinated` to wait for every member to initialize.
//! The RTI adds the shortest requested graceful stop delay once to the common safe boundary.
//! The delay must fit in `u64` nanoseconds. This profile excludes external input.

mod driver;
mod execution;
mod preflight;
mod publisher;
mod session;
mod tag_conversion;

use crate::EnclaveReport;
use boomerang_central_rti::compiled::{hosted, CentralRtiError};
use boomerang_runtime::{error::ExecutionError, execution::input::InputError, time::Tag};
use boomerang_runtime_types::image::{EnclaveId, FederateIndex};
use std::{
    collections::BTreeMap,
    net::SocketAddr,
    panic::{catch_unwind, AssertUnwindSafe},
    time::Duration,
};

pub use boomerang_central_rti::compiled::hosted::WireContract;
pub use execution::{local_route, Input};
pub use publisher::{Output, Publisher};
pub use session::Session;

/// A generated member with validated scheduler resources and deferred reactor factories.
pub trait PreparedFederate: Sized {
    /// Member in the compiled coordination roster.
    const MEMBER: FederateIndex;
    /// Local Enclaves in registration order. Sources precede their immediate local destinations.
    const ENCLAVES: &'static [&'static str];
    /// Exact contract for the selected deployment.
    fn contract() -> WireContract<'static>;
    /// Register all generated Enclaves before the member reports readiness.
    fn initialize(self, session: &mut Session<'_>) -> Result<(), FederateError>;
}

/// Construct a generated member for native execution.
pub trait PrepareFederate: PreparedFederate {
    /// Reserve resources before connecting to the RTI.
    fn prepare(
        profile: boomerang_runtime::execution::setup::ExecutionProfile,
    ) -> Result<Self, boomerang_runtime::error::SetupError<'static>>;
}

/// First failure that prevents coordinated member completion.
#[derive(Debug, thiserror::Error)]
pub enum FederateError {
    /// A member operation or application destructor unwound.
    #[error("federate panic: {0}")]
    Panic(#[doc = "Available panic diagnostic."] String),
    /// TCP or coordinator failure.
    #[error(transparent)]
    Transport(#[from] CentralRtiError),
    /// Invalid peer identity or channel metadata.
    #[error(transparent)]
    Wire(#[from] boomerang_federated::wire::WireError),
    /// Invalid encoded application value.
    #[error(transparent)]
    Payload(#[from] boomerang_federated::wire::PayloadError),
    /// A source codec rejected its value before ordered transmission.
    #[error("payload encoding failed: {0}")]
    Encode(#[source] boomerang_federated::wire::PayloadError),
    /// The destination rejected the decoded value.
    #[error(transparent)]
    Admission(#[from] InputError),
    /// Local execution or resource preparation failed.
    #[error(transparent)]
    Execution(#[from] ExecutionError),
    /// The participant cannot continue in the current protocol phase.
    #[error("Federate execution failed: {0}")]
    Protocol(#[doc = "Phase-specific failure."] &'static str),
}

/// Local evidence from a single run, including failures before admission or after cleanup.
#[must_use = "inspect the member failure and shutdown evidence"]
#[derive(Debug, Default)]
pub struct FederateReport {
    /// First error observed by this member.
    pub failure: Option<FederateError>,
    /// One row per selected local Enclave, even if initialization failed.
    pub enclaves: BTreeMap<EnclaveId<'static>, EnclaveReport>,
    /// Exclusive stop boundary received from the RTI, if any.
    pub stop_tag: Option<Tag>,
    /// The RTI confirmed that every member reported cleanup. Remote process exit remains unverified.
    pub shutdown_acknowledged: bool,
}

impl FederateReport {
    /// Check both RTI shutdown evidence and local cleanup.
    pub fn check_completion(self) -> Result<Self, FederateError> {
        if let Some(failure) = self.failure {
            return Err(failure);
        }
        if !self.shutdown_acknowledged || self.stop_tag.is_none() {
            return Err(FederateError::Protocol("incomplete RTI shutdown"));
        }
        if self
            .enclaves
            .values()
            .any(|execution| !execution.is_graceful())
        {
            return Err(FederateError::Protocol("incomplete local shutdown"));
        }
        Ok(self)
    }
}

#[test]
fn member_requires_both_shutdown_signals() {
    for (shutdown_acknowledged, stop_tag) in [(true, None), (false, Some(Tag::ZERO))] {
        let report = FederateReport {
            shutdown_acknowledged,
            stop_tag,
            ..Default::default()
        };
        assert!(matches!(
            report.check_completion(),
            Err(FederateError::Protocol(_))
        ));
    }
}

/// Retain the first failure across execution and cleanup when the platform supports unwinding.
fn guarded<T>(operation: impl FnOnce() -> Result<T, FederateError>) -> Result<T, FederateError> {
    catch_unwind(AssertUnwindSafe(operation))
        .map_err(|panic| FederateError::Panic(crate::deployment::panic_message(panic)))?
}

/// Caller-thread execution of one generated member under central authority.
pub struct FederateRunner {
    /// Per-operation deadline for TCP and progress waits.
    timeout: Duration,
}

impl Default for FederateRunner {
    fn default() -> Self {
        Self {
            timeout: hosted::DEFAULT_TIMEOUT,
        }
    }
}

impl FederateRunner {
    /// Select a positive admission, reply and shutdown timeout.
    pub fn new(timeout: Duration) -> Result<Self, FederateError> {
        if timeout.is_zero() || std::time::Instant::now().checked_add(timeout).is_none() {
            return Err(FederateError::Protocol("invalid operation timeout"));
        }
        Ok(Self { timeout })
    }

    /// Run one prepared member until a reaction requests graceful shutdown.
    /// Success requires local retirement, coordinated cleanup and acknowledged shutdown.
    pub fn run<P: PreparedFederate>(&self, parts: P, address: SocketAddr) -> FederateReport {
        let mut report = FederateReport {
            enclaves: P::ENCLAVES
                .iter()
                .map(|name| (EnclaveId::new(name), EnclaveReport::default()))
                .collect(),
            ..Default::default()
        };
        report.failure = guarded(|| self.execute(parts, address, &mut report)).err();
        report
    }

    /// Preserve ownership of the report across connection setup and teardown.
    fn execute<P: PreparedFederate>(
        &self,
        parts: P,
        address: SocketAddr,
        report: &mut FederateReport,
    ) -> Result<(), FederateError> {
        let contract = P::contract();
        let identity = contract.handshake(P::MEMBER)?.coordination;
        let routes = preflight::Preflight::new(&contract, P::MEMBER);
        let connection = hosted::connect(address, P::MEMBER, contract, self.timeout)?;
        let mut session = Session::new(
            connection,
            self.timeout,
            report,
            routes,
            identity,
            P::MEMBER,
        );
        session.admit()?;
        if let Err(error) = driver::run(&mut session, parts).and_then(|()| session.finish()) {
            session.abort(&error);
            return Err(error);
        }
        Ok(())
    }
}

/// Correlate one actual callback with the Enclave and member that own its reaction index.
#[doc(hidden)]
pub fn trace_reaction(
    identity: boomerang_central_rti::compiled::CoordinationIdentity,
    member: FederateIndex,
    enclave: &'static str,
    reaction: boomerang_runtime_types::image::ReactionIndex,
    tag: Tag,
    invoke: impl FnOnce() -> boomerang_runtime::execution::invocation::CallbackOutcome,
) -> boomerang_runtime::execution::invocation::CallbackOutcome {
    let tag = tag_conversion::wire_tag(tag);
    let record = |event: &'static str| {
        tracing::debug!(target: "boomerang::coordination", event,
            coordination = identity.bytes().as_slice(), federate = member.as_u32(),
            enclave, reaction = reaction.as_u32(), tag_kind = tag.kind_str(),
            tag_offset_ns = tag.offset_ns(), tag_microstep = tag.microstep());
    };
    record("coordination.reaction.started");
    let outcome = invoke();
    record("coordination.reaction.finished");
    outcome
}
