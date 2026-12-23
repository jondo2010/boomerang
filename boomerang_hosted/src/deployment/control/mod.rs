//! Bounded control transport for one native deployment.
//!
//! The runner creates shared [`Control`] endpoints and one exclusive [`CoordinatorLoop`].
//! `DeploymentRunner::run` drives that loop on its calling thread until every worker joins.
//! Only that caller owns the portable coordinator, native handles, and mutable reports.
//! Workers submit typed lifecycle operations through a setup-allocated bounded channel.
//! Cold phase-only reports wait for the next control inspection unless the queue fills or the worker exits.
//! Each worker retains one response inbox for preparation, startup, and participant exchanges.
//! At most one exchange is outstanding per worker. The coordinator never blocks on response delivery.
//! Ordinary turns read only the published revision when coordination remains unchanged.
//!
//! Failure publishers wait on the same retained notification as external observers.
//! The coordinator publishes the first cause before that notification permits cancellation or payload destruction.
//! Control traffic never uses native input capacity. A full control queue applies backpressure; it discards no lifecycle message.
//! Preparation and startup release through worker response inboxes.
//! External observers use one permanent failure-or-joined-completion notification.
//! Shared endpoints retain immutable results after the coordinator retires.
//!
//! Producer reservation still takes [`Control::admission`] before destination admission.
//! This mutex protects acceptance closure, not the coordinator or reports.
//! The coordinator takes the same mutex during final idle validation and stop publication.
//! Native inbox publication and ordinary worker claims bypass this exclusion lock.

use super::{
    config::ExecutionOptions,
    report::{HostedFailure, TerminalStatus, WorkerPhase},
    supervision::Operation,
};
use crate::{signal::WakeChannel, HostedSignal};
use boomerang_runtime::{
    error::ExecutionError,
    execution::deployment::{
        CoordinationAccess, CoordinationCommand, CoordinationView, MemberIndex,
    },
    sched::{effects::DirectSummary, lifecycle::StopRequest},
};
use boomerang_runtime_types::image::{EnclaveId, ReactorIndex};
use crossbeam_channel::{bounded, Receiver, Sender, TrySendError};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
};

/// Fixed lifecycle queue capacity and maximum commands processed before each deadline inspection.
const CONTROL_CAPACITY: usize = 64;

mod coordinator;
pub(super) use coordinator::{CoordinatorLoop, WorkerRecord};

/// Reads `(admission_revision, outstanding_obligations)` under producer exclusion.
/// The reader acquires only its destination gate; it never requests coordinator access.
pub(crate) type AdmissionMonitor = Box<dyn Fn() -> (u64, u32) + Send + Sync>;

/// Fixed identity and optional deadline publication backing installed before worker launch.
pub(super) struct Metadata {
    /// Dense local keys and optional deadline records, indexed by stable Enclave identity.
    pub members: BTreeMap<EnclaveId<'static>, (MemberIndex, Option<Arc<Operation>>)>,
}

/// Owned lifecycle message. Values and application images never cross this channel.
pub(super) enum Message {
    /// One participant operation; its response destination belongs to the registered worker.
    Participant {
        /// Identifies the worker that awaits the reply.
        member: MemberIndex,
        /// Requests a portable lifecycle decision.
        command: CoordinationCommand,
    },
    /// Native first-failure candidate, acknowledged after selected-cause publication.
    Failure(Arc<HostedFailure>),
    /// Signal failure without native detail; the owner supplies its retained worker phase before acknowledgement.
    SignalFailure(EnclaveId<'static>, ExecutionError),
    /// Prepared gate inspection installed before any factory executes.
    Prepared(EnclaveId<'static>, AdmissionMonitor),
    /// Factory completion, followed by the permanent startup barrier.
    Ready(EnclaveId<'static>),
    /// Cold diagnostic milestone; callback entry and return send no such message.
    Phase(EnclaveId<'static>, WorkerPhase),
    /// Final direct-effect summaries moved once before application destruction.
    Effects(EnclaveId<'static>, BTreeMap<ReactorIndex, DirectSummary>),
    /// Successful authored resource destruction.
    Cleanup(EnclaveId<'static>),
    /// Explicit owner control, separate from application input capacity.
    Stop(StopRequest),
    /// Test harness access to canonical evidence through the same bounded consumer.
    #[cfg(test)]
    Inspect(test::Inspection),
}

/// Shared endpoints and immutable published results; this type owns no mutable coordinator state.
pub(crate) struct Control {
    /// Queue sender installed at construction with a fixed deployment control capacity.
    pub(super) sender: Sender<Message>,
    /// Producer exclusion and retained external-acceptance closure.
    pub(super) admission: Mutex<()>,
    /// Monotonic acceptance-closure publication; final idle validation writes this under producer exclusion.
    pub(super) closed: AtomicBool,
    /// Coordinator-selected abort, sampled before a parallel helper starts a body.
    #[cfg(feature = "parallel")]
    pub(super) parallel_aborted: AtomicBool,
    /// Immutable application policy and native mechanisms.
    pub(super) options: ExecutionOptions,
    /// Checked identities and deadline records installed once before launch.
    pub(super) metadata: OnceLock<Metadata>,
    /// Per-member worker notifications installed before launch.
    pub(super) signals: OnceLock<Vec<HostedSignal>>,
    /// Published decision revision for unchanged ordinary turns.
    pub(super) revision: AtomicU64,
    /// Selected portable cause shared directly with worker signals.
    pub(super) failure: Arc<OnceLock<ExecutionError>>,
    /// Native detail for that same selected cause.
    pub(super) detail: OnceLock<Arc<HostedFailure>>,
    /// Final publication after every launched worker joins; failure still takes precedence in `status()`.
    pub(super) verified: AtomicBool,
    /// Permanent startup release, retained after later failure.
    pub(super) started: AtomicBool,
    /// Broadcast selected failure or joined success through sender disconnection.
    pub(super) terminal: Receiver<()>,
    /// Coordinator wake for new messages, deadline publication, and external clock advancement.
    pub(super) wake: WakeChannel,
}

impl Control {
    /// Allocates lifecycle transport and one external-observer notification before registration.
    pub(in crate::deployment) fn new(options: ExecutionOptions) -> (Arc<Self>, CoordinatorLoop) {
        let (sender, receiver) = bounded(CONTROL_CAPACITY);
        let (terminal_tx, terminal) = bounded(0);
        let control = Arc::new(Self {
            sender,
            admission: Mutex::new(()),
            closed: AtomicBool::new(false),
            #[cfg(feature = "parallel")]
            parallel_aborted: AtomicBool::new(false),
            options,
            metadata: OnceLock::new(),
            signals: OnceLock::new(),
            revision: AtomicU64::new(0),
            failure: Arc::new(OnceLock::new()),
            detail: OnceLock::new(),
            verified: AtomicBool::new(false),
            started: AtomicBool::new(false),
            terminal,
            wake: WakeChannel::default(),
        });
        let coordinator = CoordinatorLoop::new(control.clone(), receiver, terminal_tx);
        (control, coordinator)
    }
    /// Sends a lifecycle operation with bounded backpressure, then wakes its exclusive consumer.
    pub(super) fn send(&self, message: Message) -> bool {
        let sent = match self.sender.try_send(message) {
            Ok(()) => true,
            Err(TrySendError::Disconnected(_)) => false,
            Err(TrySendError::Full(message)) => {
                // Capacity backpressure must wake the exclusive consumer before this producer waits.
                self.wake.publish();
                self.sender.send(message).is_ok()
            }
        };
        self.wake.publish();
        sent
    }
    /// Maps a selected Enclave to its coordinator index.
    pub fn member(&self, enclave: EnclaveId<'static>) -> MemberIndex {
        self.metadata.get().expect("installed membership").members[&enclave].0
    }
    /// Reports whether the coordinator released the startup barrier.
    pub fn start_allowed(&self) -> bool {
        self.started.load(Ordering::Acquire)
    }
    /// Runs an admission operation with a stable closure status.
    pub fn with_admission<R>(&self, operation: impl FnOnce(bool) -> R) -> R {
        let _exclusion = self.admission.lock().expect("admission exclusion poisoned");
        operation(self.closed.load(Ordering::Acquire))
    }
    /// Checks the latest abort decision before a helper enters authored code.
    #[cfg(feature = "parallel")]
    pub(crate) fn parallel_abort_requested(&self) -> bool {
        self.parallel_aborted.load(Ordering::Acquire)
    }
    /// Reads failure or verified completion without blocking.
    pub fn status(&self) -> TerminalStatus {
        // The portable cause is the publication barrier for both signal readers and native status readers.
        if let Some(failure) = self.failure.get().and_then(|_| self.detail.get()) {
            TerminalStatus::Failed(failure.clone())
        } else if self.verified.load(Ordering::Acquire) {
            TerminalStatus::Succeeded
        } else {
            TerminalStatus::Pending
        }
    }
    /// Waits on permanent failure or verified-completion publication without driving coordination.
    pub fn wait(&self) -> TerminalStatus {
        let _ = self.terminal.recv();
        self.status()
    }
    /// Returns only the coordinator-selected cause.
    pub fn failure(&self) -> Option<ExecutionError> {
        self.failure.get().copied()
    }
    /// Submits the signal cause and any native detail for coordinator selection.
    pub fn retain_failure(
        &self,
        enclave: EnclaveId<'static>,
        error: ExecutionError,
        detail: Option<Arc<HostedFailure>>,
    ) {
        if self.failure().is_some() {
            return;
        }
        if let Some(detail) = detail {
            self.fail_shared(detail);
        } else if !self.verified.load(Ordering::Acquire)
            && self.send(Message::SignalFailure(enclave, error))
        {
            let _ = self.terminal.recv();
        }
    }

    /// Waits for terminal publication after submission of a native failure.
    fn fail_shared(&self, failure: Arc<HostedFailure>) {
        if self.failure().is_some() || self.verified.load(Ordering::Acquire) {
            return;
        }
        if self.send(Message::Failure(failure)) {
            let _ = self.terminal.recv();
        }
    }
    /// Waits for selected-cause publication before the caller destroys rejected values or begins cleanup.
    pub fn fail(&self, failure: HostedFailure) {
        self.fail_shared(Arc::new(failure));
    }
    /// Queues cold diagnostics without waking coordination for every ordinary parking transition.
    /// These reports release no barrier and select no lifecycle transition.
    /// Full queues wake the consumer before backpressure. Exit always wakes the owner path.
    pub fn phase(&self, enclave: EnclaveId<'static>, phase: WorkerPhase) {
        let message = Message::Phase(enclave, phase);
        if phase == WorkerPhase::Exited {
            self.send(message);
            return;
        }
        match self.sender.try_send(message) {
            Ok(()) | Err(TrySendError::Disconnected(_)) => {}
            Err(TrySendError::Full(message)) => {
                self.send(message);
            }
        }
    }
    /// Accepts an external stop request without a coordinator round trip.
    /// Before `run()`, a full inbox returns capacity failure instead of blocking its future consumer.
    pub fn stop(&self, request: StopRequest) -> Result<(), ExecutionError> {
        if self.verified.load(Ordering::Acquire) {
            return self.failure().map_or(Ok(()), Err);
        }
        let result = self
            .sender
            .try_send(Message::Stop(request))
            .map_err(|error| match error {
                TrySendError::Full(_) => ExecutionError::Capacity {
                    resource: "deployment control",
                },
                TrySendError::Disconnected(_) => ExecutionError::Platform,
            });
        self.wake.publish();
        result
    }
}

/// Worker-owned receive endpoint for one logical duplex control connection.
///
/// All workers submit events to `Control::sender`. Each worker alone consumes its registered response inbox.
/// Preparation and factory completion each wait for a barrier response before the next stage starts.
/// The portable participant then reuses that same inbox for acknowledged coordination exchanges.
/// A revision change wakes the existing application wait; its next inspection receives the current stop or failure instruction.
/// No response sender crosses the event queue, and ordinary unchanged turns perform no channel exchange.
pub(super) struct WorkerControl {
    /// Shared event sender and immutable decision publication.
    control: Arc<Control>,
    /// Sole receiver for this worker's one outstanding exchange.
    received: Receiver<Result<CoordinationView, ExecutionError>>,
}
impl WorkerControl {
    /// Pairs shared control with the reply channel for one worker.
    pub fn new(
        control: Arc<Control>,
        received: Receiver<Result<CoordinationView, ExecutionError>>,
    ) -> Self {
        Self { control, received }
    }
    /// Waits for the coordinator response to one request.
    fn exchange(&self, message: Message) -> Result<CoordinationView, ExecutionError> {
        if !self.control.send(message) {
            return Err(ExecutionError::Platform);
        }
        self.received
            .recv()
            .unwrap_or(Err(ExecutionError::Platform))
    }
    /// Registers admission monitoring and waits for all workers to prepare.
    pub fn prepared(&self, enclave: EnclaveId<'static>, monitor: AdmissionMonitor) -> bool {
        self.exchange(Message::Prepared(enclave, monitor))
            .is_ok_and(|view| view.failure.is_none())
    }
    /// Reports factory completion and checks permission to start.
    pub fn ready(&self, enclave: EnclaveId<'static>) -> bool {
        self.exchange(Message::Ready(enclave))
            .is_ok_and(|view| view.started && view.failure.is_none())
    }
}
impl CoordinationAccess for WorkerControl {
    fn revision(&self) -> u64 {
        self.control.revision.load(Ordering::Acquire)
    }
    fn coordinate(
        &self,
        member: MemberIndex,
        command: CoordinationCommand,
    ) -> Result<CoordinationView, ExecutionError> {
        self.exchange(Message::Participant { member, command })
    }
}

#[cfg(test)]
mod test;
