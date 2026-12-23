//! Exclusive deployment state and the bounded native coordinator loop.
//!
//! `DeploymentRunner::run` owns this loop on its calling thread, normally main.
//! Each Enclave worker retains its application and one duplex control endpoint.
//! Each turn handles at most one queue capacity of lifecycle messages before deadline inspection.
//! Thus continuous control traffic cannot postpone deadline checks without a bound.
//! Authored factories, callbacks, and destructors remain on their assigned Enclave workers.
//!
//! Only final idle validation and acceptance-closure publication take producer exclusion.
//! Reports and the portable coordinator require no shared mutation lock.
//! Replies follow complete mutation and publication. Startup barriers use the same response inbox as participant exchanges.
//! This loop also joins native handles. A final worker message alone does not establish thread exit.

use super::super::{
    report::{FailureCause, HostedFailure, JoinedReport, WorkerPhase, WorkerReport},
    supervision::Operation,
};
use super::{AdmissionMonitor, Control, Message, Metadata, CONTROL_CAPACITY};
use boomerang_runtime::{
    error::ExecutionError,
    execution::deployment::{
        CoordinationCommand, CoordinationView, Coordinator, DeploymentStatus, FailureRecord,
        MemberIndex, MemberState,
    },
    storage::TableStorage,
    time::ExecutionEpoch,
};
use boomerang_runtime_types::image::EnclaveId;
use crossbeam_channel::{Receiver, Sender};
use std::{
    collections::BTreeMap,
    sync::{atomic::Ordering, Arc},
    thread::JoinHandle,
    time::Duration,
};
use tinymap::{HeapSealedTinyMap, TinyMapBuilder, TinyMapMut, TinyMapRef};

/// Fixed member storage allocated once during native setup.
pub(in crate::deployment) struct MemberTable(HeapSealedTinyMap<MemberIndex, MemberState>);
impl TableStorage<MemberIndex, MemberState> for MemberTable {
    fn view(&self) -> TinyMapRef<'_, MemberIndex, MemberState> {
        self.0.as_ref()
    }
    fn view_mut(&mut self) -> TinyMapMut<'_, MemberIndex, MemberState> {
        self.0.as_mut()
    }
}

/// Coordinator-owned native evidence for one selected Enclave.
pub(in crate::deployment) struct WorkerRecord {
    /// Addressed response destination; the worker permits only one outstanding exchange.
    reply: Sender<Result<CoordinationView, ExecutionError>>,
    /// Deferred startup response, released when the portable barrier completes or fails.
    barrier: Option<StartupBarrier>,
    /// Actual native handle, retained until this caller verifies thread exit.
    pub handle: Option<JoinHandle<()>>,
    /// Last cold milestone; ordinary callbacks retain their phase locally.
    pub phase: WorkerPhase,
    /// Optional atomic deadline publisher shared with the assigned worker.
    pub operation: Option<Arc<Operation>>,
    /// Admission reader installed before the preparation barrier releases factories.
    pub admission: Option<AdmissionMonitor>,
    /// Native terminal, cleanup, effect, and verified-join evidence.
    pub report: WorkerReport,
}
impl WorkerRecord {
    /// Creates a preflight record with optional deadline tracking.
    pub fn new(
        report: WorkerReport,
        monitored: bool,
        reply: Sender<Result<CoordinationView, ExecutionError>>,
    ) -> Self {
        Self {
            reply,
            barrier: None,
            handle: None,
            phase: WorkerPhase::Preflight,
            operation: monitored.then(|| Arc::new(Operation::default())),
            admission: None,
            report,
        }
    }
}

/// Startup exchange that currently waits for the portable deployment barrier.
#[derive(Clone, Copy, PartialEq, Eq)]
enum StartupBarrier {
    /// Runtime storage and peer destinations exist on every worker.
    Prepared,
    /// Every authored factory returned successfully.
    Ready,
}

/// Sole mutable owner of portable deployment policy and cold native evidence.
pub(in crate::deployment) struct CoordinatorLoop {
    /// Shared endpoints and immutable publication cells.
    pub control: Arc<Control>,
    /// Sole lifecycle queue consumer, dropped explicitly at retirement.
    receiver: Receiver<Message>,
    /// Fixed portable membership and lifecycle authority.
    pub coordinator: Coordinator<MemberTable>,
    /// Native evidence retained without sharing mutable rows with workers or observers.
    pub workers: BTreeMap<EnclaveId<'static>, WorkerRecord>,
    /// Stable identity lookup in the coordinator's typed dense member domain.
    identities: Vec<EnclaveId<'static>>,
    /// Releases failure observers immediately; successful retirement still requires separate owner join verification.
    terminal: Option<Sender<()>>,
}
impl CoordinatorLoop {
    /// Attaches native channels before membership selection.
    pub fn new(control: Arc<Control>, receiver: Receiver<Message>, terminal: Sender<()>) -> Self {
        let coordinator = Coordinator::new(
            ExecutionEpoch(0),
            control.options.idle,
            MemberTable(TinyMapBuilder::heap().seal()),
        )
        .expect("empty member domain");
        Self {
            control,
            receiver,
            coordinator,
            workers: BTreeMap::new(),
            identities: Vec::new(),
            terminal: Some(terminal),
        }
    }
    /// Builds the member table and publishes the worker lookup for this epoch.
    pub fn initialize(
        &mut self,
        epoch: ExecutionEpoch,
        identities: Vec<EnclaveId<'static>>,
    ) -> Result<(), ExecutionError> {
        let mut rows = TinyMapBuilder::heap();
        for id in &identities {
            rows.try_insert(MemberState::new(*id))
                .map_err(|_| ExecutionError::Capacity {
                    resource: "deployment members",
                })?;
        }
        self.coordinator =
            Coordinator::new(epoch, self.control.options.idle, MemberTable(rows.seal()))?;
        self.identities = identities;
        let members = self
            .workers
            .iter()
            .map(|(id, row)| {
                (
                    *id,
                    (
                        self.coordinator.member(*id).expect("selected member"),
                        row.operation.clone(),
                    ),
                )
            })
            .collect();
        assert!(
            self.control.metadata.set(Metadata { members }).is_ok(),
            "one member roster"
        );
        self.publish();
        Ok(())
    }
    /// Reports the end of launch and publishes the coordinator decision.
    pub fn launch_complete(&mut self) -> Result<(), ExecutionError> {
        let result = self.coordinator.launch_complete();
        self.publish();
        result
    }
    /// Retains native detail only when this candidate wins portable first-failure selection.
    pub fn fail(&mut self, failure: HostedFailure) {
        self.fail_shared(Arc::new(failure));
    }
    /// Retains native detail if the coordinator selects this failure.
    fn fail_shared(&mut self, failure: Arc<HostedFailure>) {
        let member = failure.enclave.and_then(|id| self.coordinator.member(id));
        if self.coordinator.fail(FailureRecord {
            member,
            operation: failure.operation,
            error: failure.runtime_error(),
        }) {
            let _ = self.control.detail.set(failure);
        }
        self.publish();
    }
    /// Reports a runtime error from the running phase.
    fn runtime_failure(&mut self, enclave: Option<EnclaveId<'static>>, error: ExecutionError) {
        self.fail(HostedFailure {
            enclave,
            operation: WorkerPhase::Running,
            cause: FailureCause::Runtime(error),
        });
    }
    /// Publishes complete decisions before replies or wake notifications become observable.
    fn publish(&mut self) {
        let mut selected = false;
        if let Some(failure) = self.coordinator.failure() {
            self.control.detail.get_or_init(|| {
                Arc::new(HostedFailure {
                    enclave: failure.member.map(|member| {
                        TinyMapRef::<MemberIndex, _>::from_slice(&self.identities)[member]
                    }),
                    operation: failure.operation,
                    cause: FailureCause::Runtime(failure.error),
                })
            });
            selected = self.control.failure.set(failure.error).is_ok();
        }
        if self.coordinator.external_closed() && !self.control.closed.load(Ordering::Acquire) {
            let _exclusion = self
                .control
                .admission
                .lock()
                .expect("admission exclusion poisoned");
            self.control.closed.store(true, Ordering::Release);
        }
        #[cfg(feature = "parallel")]
        if !self.identities.is_empty()
            && self.coordinator.instruction(MemberIndex::new(0))
                == boomerang_runtime::execution::deployment::StopControl::Abort
        {
            self.control.parallel_aborted.store(true, Ordering::Release);
        }
        if self.control.revision.load(Ordering::Relaxed) != self.coordinator.revision() {
            self.control
                .revision
                .store(self.coordinator.revision(), Ordering::Release);
        }
        let started =
            self.coordinator.start_allowed() && !self.control.started.load(Ordering::Relaxed);
        if started {
            self.control.started.store(true, Ordering::Release);
        }
        if selected {
            self.terminal.take();
            self.release_barrier(StartupBarrier::Prepared);
            self.release_barrier(StartupBarrier::Ready);
        } else if started {
            self.release_barrier(StartupBarrier::Ready);
        }
    }
    /// Releases each waiting startup exchange once. One outstanding exchange guarantees one free response slot.
    fn release_barrier(&mut self, barrier: StartupBarrier) {
        for (id, row) in &mut self.workers {
            if row.barrier == Some(barrier) {
                row.barrier = None;
                let result = self
                    .coordinator
                    .coordinate(self.control.member(*id), CoordinationCommand::Inspect);
                // A worker cannot issue its next exchange before consuming this response.
                Self::reply(row, result);
            }
        }
    }
    /// Sends without coordinator backpressure. A full inbox violates the single-outstanding-exchange protocol.
    fn reply(row: &WorkerRecord, result: Result<CoordinationView, ExecutionError>) {
        match row.reply.try_send(result) {
            Ok(()) | Err(crossbeam_channel::TrySendError::Disconnected(_)) => {}
            Err(crossbeam_channel::TrySendError::Full(_)) => {
                panic!("worker response inbox already contains its outstanding reply")
            }
        }
    }
    /// Delivers decision changes without synchronously submitting a failure back to this same owner.
    fn wake_workers(&mut self) {
        let mut exhausted = false;
        if let Some(signals) = self.control.signals.get() {
            for signal in signals {
                exhausted |= !signal.publish_control();
            }
        }
        if exhausted && self.coordinator.failure().is_none() {
            self.runtime_failure(None, ExecutionError::GenerationExhausted);
        }
    }
    /// Validates every idle candidate while fresh reservation acceptance remains excluded.
    fn validate_idle(&mut self) {
        let control = &self.control;
        let exclusion = control
            .admission
            .lock()
            .expect("admission exclusion poisoned");
        let identities = TinyMapRef::<MemberIndex, _>::from_slice(&self.identities);
        let workers = &self.workers;
        let result = self.coordinator.try_idle_stop(|member| {
            workers[&identities[member]]
                .admission
                .as_ref()
                .map_or((u64::MAX, u32::MAX), |monitor| monitor())
        });
        control
            .closed
            .store(self.coordinator.external_closed(), Ordering::Release);
        drop(exclusion);
        if let Err(error) = result {
            self.runtime_failure(None, error);
        }
    }
    /// Applies one worker or observer message to deployment state.
    fn handle(&mut self, message: Message) {
        let previous = self.coordinator.instruction(MemberIndex::new(0));
        let previous_failure = self.coordinator.failure();
        let previous_preparation = self.coordinator.preparation_complete();
        let startup = match &message {
            Message::Prepared(id, _) | Message::Ready(id) => Some(*id),
            _ => None,
        };
        match message {
            Message::Participant { member, command } => {
                let mut result = self.coordinator.coordinate(member, command);
                if result.is_ok() {
                    if let CoordinationCommand::Terminal(terminal) = command {
                        let id = self.coordinator.enclave(member).expect("checked member");
                        self.workers
                            .get_mut(&id)
                            .expect("selected worker")
                            .report
                            .execution
                            .terminal = Some(terminal);
                    }
                    if matches!(command, CoordinationCommand::Idle(_)) {
                        self.validate_idle();
                        result = self
                            .coordinator
                            .coordinate(member, CoordinationCommand::Inspect);
                    }
                }
                self.publish();
                let id = self.coordinator.enclave(member).expect("checked member");
                Self::reply(&self.workers[&id], result);
            }
            Message::Failure(failure) => self.fail_shared(failure),
            Message::SignalFailure(enclave, error) => {
                let operation = self.workers[&enclave].phase;
                self.fail(HostedFailure {
                    enclave: Some(enclave),
                    operation,
                    cause: FailureCause::Runtime(error),
                });
            }
            Message::Prepared(id, monitor) => {
                let worker = self.workers.get_mut(&id).expect("selected worker");
                worker.barrier = Some(StartupBarrier::Prepared);
                worker.admission = Some(monitor);
                if let Err(error) = self.coordinator.prepared(self.control.member(id)) {
                    self.runtime_failure(Some(id), error);
                }
            }
            Message::Ready(id) => {
                let worker = self.workers.get_mut(&id).expect("selected worker");
                worker.barrier = Some(StartupBarrier::Ready);
                worker.phase = WorkerPhase::Ready;
                if let Err(error) = self.coordinator.ready(self.control.member(id)) {
                    self.runtime_failure(Some(id), error);
                }
            }
            Message::Phase(id, phase) => {
                self.workers.get_mut(&id).expect("selected worker").phase = phase
            }
            Message::Effects(id, effects) => self
                .workers
                .get_mut(&id)
                .expect("selected worker")
                .report
                .execution
                .effects
                .extend(effects),
            Message::Cleanup(id) => {
                if let Err(error) = self.coordinator.cleanup_complete(self.control.member(id)) {
                    self.runtime_failure(Some(id), error);
                }
                self.workers
                    .get_mut(&id)
                    .expect("selected worker")
                    .report
                    .execution
                    .cleanup_complete = true;
            }
            Message::Stop(request) => {
                if let Err(error) = self.coordinator.stop(request) {
                    self.runtime_failure(None, error);
                }
            }
            #[cfg(test)]
            Message::Inspect(inspect) => inspect(self),
        }
        self.publish();
        if !previous_preparation && self.coordinator.preparation_complete() {
            self.release_barrier(StartupBarrier::Prepared);
        }
        if let Some(id) = startup {
            // A worker can finish preparation or its factory after a peer already selected failure.
            if self.coordinator.failure().is_some() && self.workers[&id].barrier.is_some() {
                self.workers.get_mut(&id).expect("selected worker").barrier = None;
                let result = self
                    .coordinator
                    .coordinate(self.control.member(id), CoordinationCommand::Inspect);
                Self::reply(&self.workers[&id], result);
            }
        }
        if self.coordinator.instruction(MemberIndex::new(0)) != previous
            || self.coordinator.failure() != previous_failure
        {
            self.wake_workers();
        }
    }
    /// Records worker exit and the result of the native join.
    pub fn exited(&mut self, id: EnclaveId<'static>, joined: bool) {
        if let Err(error) = self.coordinator.exited(self.control.member(id)) {
            self.runtime_failure(Some(id), error);
        }
        self.workers
            .get_mut(&id)
            .expect("selected worker")
            .report
            .joined = joined;
    }
    /// Inspects deadlines once after a bounded batch, outside producer exclusion and destination locks.
    pub fn turn(&mut self) -> Option<Duration> {
        self.control.wake.take();
        for _ in 0..CONTROL_CAPACITY {
            // Publication queues the message before its retained wake. Avoid the empty-receive fence during deadline-only turns.
            if self.receiver.is_empty() {
                break;
            }
            match self.receiver.try_recv() {
                Ok(message) => self.handle(message),
                Err(_) => break,
            }
        }
        if !self.receiver.is_empty() {
            self.control.wake.publish();
        }
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.inspect_deadlines())) {
            Ok(timeout) => timeout,
            Err(panic) => {
                self.fail(HostedFailure {
                    enclave: None,
                    operation: WorkerPhase::Running,
                    cause: FailureCause::Panic(super::super::worker::panic_message(panic)),
                });
                self.wake_workers();
                None
            }
        }
    }
    /// Checks the earliest active deadline and returns the next wait duration.
    fn inspect_deadlines(&mut self) -> Option<Duration> {
        if self.coordinator.failure().is_some() || !self.control.options.deadlines.enabled() {
            return None;
        }
        let next = self
            .workers
            .iter()
            .filter_map(|(id, row)| {
                row.operation.as_ref().and_then(|operation| {
                    operation
                        .snapshot()
                        .map(|snapshot| (*id, operation, snapshot))
                })
            })
            .min_by_key(|(_, _, snapshot)| snapshot.deadline);
        let (id, operation, snapshot) = next?;
        let now = self.control.options.supervisor_clock.now();
        if now < snapshot.deadline {
            return self
                .control
                .options
                .supervisor_clock
                .wait_for(snapshot.deadline);
        }
        if operation.expire(snapshot) {
            self.fail(HostedFailure {
                enclave: Some(id),
                operation: super::super::supervision::phase(snapshot.state)
                    .expect("active operation"),
                cause: FailureCause::Deadline,
            });
            self.wake_workers();
        } else {
            // The worker invalidated this snapshot. Retry after the next bounded control batch.
            self.control.wake.publish();
        }
        None
    }

    /// Drives coordination and verifies native exits before returning the final report.
    /// A blocked authored operation keeps its handle live while peer messages and deadlines remain serviceable.
    pub fn run(mut self) -> JoinedReport {
        loop {
            let timeout = self.turn();
            let finished: Vec<_> = self
                .workers
                .iter()
                .filter_map(|(id, row)| {
                    // The final phase follows all of this worker's reports in the shared event queue.
                    // A finished thread without that phase is joinable once its remaining messages drain.
                    row.handle
                        .as_ref()
                        .is_some_and(|handle| handle.is_finished())
                        .then_some(())
                        .filter(|_| row.phase == WorkerPhase::Exited || self.receiver.is_empty())
                        .map(|_| *id)
                })
                .collect();
            let joined = !finished.is_empty();
            for id in finished {
                let handle = self
                    .workers
                    .get_mut(&id)
                    .expect("retained worker")
                    .handle
                    .take()
                    .expect("native handle");
                if let Err(panic) = handle.join() {
                    self.fail(HostedFailure {
                        enclave: Some(id),
                        operation: WorkerPhase::Cleanup,
                        cause: FailureCause::Panic(super::super::worker::panic_message(panic)),
                    });
                    self.wake_workers();
                }
                self.exited(id, true);
            }
            if joined {
                // Reinspect messages and deadlines before waiting after native exit changes.
                continue;
            }
            if self.workers.values().all(|row| row.handle.is_none()) {
                return self.finish();
            }
            // The final worker message precedes native thread exit. Poll only that short transition.
            let exiting = self
                .workers
                .values()
                .any(|row| row.handle.is_some() && row.phase == WorkerPhase::Exited);
            let timeout = if exiting {
                Some(timeout.map_or(Duration::from_millis(1), |wait| {
                    wait.min(Duration::from_millis(1))
                }))
            } else {
                timeout
            };
            self.control.wake.wait(timeout);
        }
    }
    /// Publishes final evidence only after every launched handle joins and all remaining reports drain.
    fn finish(&mut self) -> JoinedReport {
        if self.coordinator.failure().is_none()
            && self.coordinator.status() != DeploymentStatus::Succeeded
        {
            self.runtime_failure(None, ExecutionError::Invocation);
        }
        let report = JoinedReport {
            failure: self.control.detail.get().cloned(),
            workers: core::mem::take(&mut self.workers)
                .into_iter()
                .map(|(id, row)| (id, row.report))
                .collect(),
        };
        self.control.verified.store(true, Ordering::Release);
        self.terminal.take();
        report
    }
}
