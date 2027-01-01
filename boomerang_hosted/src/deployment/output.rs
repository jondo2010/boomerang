//! Passive requests for scheduler evidence. Only the owning worker reads the machine.
//! A registered reactor has one slot, including an unread reply. Dropping the request frees it.
use super::control::Control;
use crate::HostedSignal;
use boomerang_runtime::{
    error::ExecutionError,
    execution::failure::FailureSignal,
    sched::{effects::EffectSummary, progress::Completion},
    time::{ExecutionEpoch, ProgressBound},
};
use boomerang_runtime_types::image::{EnclaveId, ReactorIndex};
use crossbeam_channel::{bounded, Receiver, Sender};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::{Duration, Instant},
};

/// Proof for one inclusive interval. Counts include all effects known at observation time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutputEvidence {
    /// Execution that owns the evidence.
    pub epoch: ExecutionEpoch,
    /// Compiled Enclave that owns the reactor.
    pub enclave: EnclaveId<'static>,
    /// Exact instance within the Enclave.
    pub reactor: ReactorIndex,
    /// Requested tag or complete physical time.
    pub bound: ProgressBound,
    /// Known device outcomes for this instance.
    pub effects: EffectSummary,
}

/// An observation ended without proof.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ObserveError {
    /// No such registered Enclave or reactor.
    #[error("unknown output reactor")]
    UnknownOwner,
    /// Another request still owns this reactor's slot.
    #[error("another request owns this reactor slot")]
    Busy,
    /// The execution failed.
    #[error("output execution failed: {0}")]
    Failed(ExecutionError),
    /// The scheduler aborted the execution.
    #[error("output request canceled")]
    Canceled,
    /// The wait expired. The scheduler retains all accepted work.
    #[error("output request timed out")]
    Timeout,
    /// The execution owner no longer accepts requests.
    #[error("execution ended before output completion")]
    Shutdown,
    /// The native clock cannot represent this bound.
    #[error("invalid output observation time")]
    InvalidTime,
}

/// Final result of one request.
type Reply = Result<OutputEvidence, ObserveError>;

/// One slot remains occupied until its caller releases the reply.
struct Query {
    /// Inclusive proof target.
    bound: ProgressBound,
    /// One clock refresh after the requested time.
    wake: Option<Instant>,
    /// Only the first terminal result consumes the sender.
    reply: Option<Sender<Reply>>,
}

#[derive(Default)]
/// Shared state for all registered reactors in one Enclave.
struct State {
    /// Reject new requests after worker exit.
    closed: bool,
    /// An empty entry reserves capacity for one observer.
    slots: BTreeMap<ReactorIndex, Option<Query>>,
}

/// One execution owns this mailbox. Only its worker publishes evidence.
struct Mailbox {
    /// Execution identity.
    epoch: ExecutionEpoch,
    /// Exact worker identity.
    enclave: EnclaveId<'static>,
    /// The deployment runner supplies the origin after setup.
    origin: OnceLock<Instant>,
    /// Deployment failures wake observers even when a callback blocks.
    control: Option<Arc<Control>>,
    /// Wake the live inbox without submitting an input.
    local: Option<Sender<()>>,
    /// Wake the deployed worker after registration.
    signal: OnceLock<HostedSignal>,
    /// Skip slot inspection when no requests need service.
    pending: AtomicBool,
    /// Serializes reservation, cancellation and publication.
    state: Mutex<State>,
}

/// A passive endpoint for one reactor in one execution. It has no stop or admission authority.
#[derive(Clone)]
pub struct OutputObserver {
    /// Shared worker endpoint.
    mailbox: Arc<Mailbox>,
    /// Compiled state owner.
    reactor: ReactorIndex,
}

/// Exclusive ownership of one request. Drop it to cancel the wait.
pub struct OutputRequest {
    /// Keeps the slot reserved through reply consumption.
    observer: OutputObserver,
    /// Receives at most one result.
    reply: Receiver<Reply>,
}

impl OutputObserver {
    /// Request proof without installing a cutoff or executing a callback.
    pub fn request(&self, bound: ProgressBound) -> Result<OutputRequest, ObserveError> {
        let mailbox = &self.mailbox;
        let mut state = mailbox.state.lock().unwrap();
        if let Some(error) = mailbox.control.as_ref().and_then(|c| c.failure()) {
            return Err(ObserveError::Failed(error));
        }
        if state.closed {
            return Err(ObserveError::Shutdown);
        }
        let slot = state.slots.get_mut(&self.reactor).unwrap();
        if slot.is_some() {
            return Err(ObserveError::Busy);
        }
        // A future native arrival at exactly this offset can still affect the interval.
        // A manual deployment has no native origin. Its reader supplies the deadline.
        let origin = mailbox
            .origin
            .get()
            .copied()
            .or_else(|| mailbox.local.as_ref().map(|_| Instant::now()));
        if origin.is_none() && bound.offset().as_nanos() > u128::from(u64::MAX) {
            return Err(ObserveError::InvalidTime);
        }
        let wake = origin
            .map(|origin| {
                origin
                    .checked_add(bound.offset())
                    .and_then(|time| time.checked_add(Duration::from_nanos(1)))
                    .ok_or(ObserveError::InvalidTime)
            })
            .transpose()?;
        let (send, reply) = bounded(1);
        *slot = Some(Query {
            bound,
            wake,
            reply: Some(send),
        });
        mailbox.pending.store(true, Ordering::Release);
        drop(state);
        if let Some(sender) = &mailbox.local {
            let _ = sender.try_send(());
        }
        if let Some(signal) = mailbox.signal.get() {
            signal.publish();
        }
        Ok(OutputRequest {
            observer: self.clone(),
            reply,
        })
    }
}

impl OutputRequest {
    /// Wait outside a reaction for proof or termination.
    pub fn wait(self) -> Reply {
        self.receive(crossbeam_channel::never())
    }
    /// Stop this wait after the supplied duration.
    pub fn wait_timeout(self, duration: Duration) -> Reply {
        self.receive(crossbeam_channel::after(duration))
    }
    /// Prefer an issued proof when timeout or shutdown races publication.
    fn receive(&self, timeout: Receiver<Instant>) -> Reply {
        let Some(control) = &self.observer.mailbox.control else {
            crossbeam_channel::select_biased! {
                recv(self.reply) -> reply => return reply.unwrap_or(Err(ObserveError::Shutdown)),
                recv(timeout) -> _ => return self.reply.try_recv().unwrap_or(Err(ObserveError::Timeout)),
            }
        };
        crossbeam_channel::select_biased! {
            recv(self.reply) -> reply => reply.unwrap_or(Err(ObserveError::Shutdown)),
            recv(control.terminal) -> _ => {
                // Finish any publication that selected its result before the failure.
                let _state = self.observer.mailbox.state.lock().unwrap();
                self.reply.try_recv().unwrap_or_else(|_| Err(control.failure().map_or(ObserveError::Shutdown, ObserveError::Failed)))
            },
            recv(timeout) -> _ => self.reply.try_recv().unwrap_or(Err(ObserveError::Timeout)),
        }
    }
}

impl Drop for OutputRequest {
    fn drop(&mut self) {
        let mailbox = &self.observer.mailbox;
        let query = mailbox
            .state
            .lock()
            .unwrap()
            .slots
            .get_mut(&self.observer.reactor)
            .unwrap()
            .take();
        // Cancel the worker deadline when a pending manual request leaves its slot.
        if query.is_some_and(|q| q.wake.is_none() && q.reply.is_some()) {
            if let Some(signal) = mailbox.signal.get() {
                signal.publish();
            }
        }
    }
}

/// Unique owner. Its drop also ends waits when setup or launch fails.
pub struct Service(Arc<Mailbox>);

impl Service {
    /// Bind to one registered native worker.
    pub(super) fn new(
        epoch: ExecutionEpoch,
        enclave: EnclaveId<'static>,
        origin: Option<Instant>,
        control: Arc<Control>,
    ) -> Self {
        Self(Arc::new(Mailbox {
            epoch,
            enclave,
            origin: origin.map(OnceLock::from).unwrap_or_default(),
            control: Some(control),
            local: None,
            signal: OnceLock::new(),
            pending: AtomicBool::new(false),
            state: Mutex::default(),
        }))
    }
    /// Create the inbox before the live clock exists.
    pub(crate) fn local(wake: Sender<()>) -> Self {
        Self(Arc::new(Mailbox {
            epoch: ExecutionEpoch(1),
            enclave: EnclaveId::new("local"),
            origin: OnceLock::new(),
            control: None,
            local: Some(wake),
            signal: OnceLock::new(),
            pending: AtomicBool::new(false),
            state: Mutex::default(),
        }))
    }

    /// Map requests from before startup to the actual clock origin.
    pub(crate) fn start(&self, origin: Instant) {
        let mut state = self.0.state.lock().unwrap();
        let _ = self.0.origin.set(origin);
        for query in state.slots.values_mut().flatten() {
            query.wake = origin
                .checked_add(query.bound.offset())
                .and_then(|at| at.checked_add(Duration::from_nanos(1)));
        }
    }

    /// Reuse one reservation for repeated registrations of the same instance.
    pub(crate) fn observer(&self, reactor: ReactorIndex) -> OutputObserver {
        self.0
            .state
            .lock()
            .unwrap()
            .slots
            .entry(reactor)
            .or_default();
        OutputObserver {
            mailbox: self.0.clone(),
            reactor,
        }
    }
    /// Install the native wake endpoint before startup.
    pub(super) fn attach(&self, signal: HostedSignal) {
        let _ = self.0.signal.set(signal);
    }
    /// The scheduler can close at the bound, or one tick later for a zero-delay arrival.
    /// Compare against its last sample so an advance before registration still triggers a retry.
    #[cfg(feature = "manual-clock")]
    pub(super) fn manual_deadline(&self, sampled: Duration) -> Option<Duration> {
        if !self.0.pending.load(Ordering::Acquire) {
            return None;
        }
        self.0
            .state
            .lock()
            .unwrap()
            .slots
            .values()
            .flatten()
            .filter(|query| query.reply.is_some())
            .filter_map(|query| {
                let at = query.bound.offset();
                if sampled < at {
                    Some(at)
                } else if sampled == at {
                    at.checked_add(Duration::from_nanos(1))
                } else {
                    None
                }
            })
            .min()
    }

    /// Read existing proofs and combine the earliest requested wake with the normal worker wait.
    pub(crate) fn poll(
        &self,
        waiting: bool,
        mut read: impl FnMut(
            ReactorIndex,
            ProgressBound,
        ) -> (Completion, Result<EffectSummary, ExecutionError>),
    ) -> Option<Instant> {
        if !self.0.pending.load(Ordering::Acquire) {
            return None;
        }
        let mut state = self.0.state.lock().unwrap();
        let mut pending = false;
        let mut next = None;
        for (&reactor, slot) in &mut state.slots {
            let Some(query) = slot else { continue };
            if query.reply.is_none() {
                continue;
            }
            let (completion, effects) = read(reactor, query.bound);
            let result = match completion {
                Completion::Pending => {
                    pending = true;
                    if let Some(wake) = query.wake {
                        next = Some(next.map_or(wake, |t: Instant| t.min(wake)));
                        if waiting && wake <= Instant::now() {
                            query.wake = None;
                        }
                    }
                    continue;
                }
                Completion::Failed(e) => Err(ObserveError::Failed(e)),
                Completion::Canceled(_) => Err(ObserveError::Canceled),
                Completion::Complete => effects
                    .map(|effects| OutputEvidence {
                        epoch: self.0.epoch,
                        enclave: self.0.enclave,
                        reactor,
                        bound: query.bound,
                        effects,
                    })
                    .map_err(ObserveError::Failed),
            };
            // Select the result under the same lock as the terminal receiver.
            let result = match self
                .0
                .control
                .as_ref()
                .and_then(|control| control.failure())
            {
                Some(error) => Err(ObserveError::Failed(error)),
                None => result,
            };
            let _ = query.reply.take().unwrap().try_send(result);
        }
        self.0.pending.store(pending, Ordering::Release);
        next
    }
}

impl Service {
    /// Finish outstanding requests before application state starts cleanup.
    pub(crate) fn close(&self, reason: ObserveError) {
        let mut state = self.0.state.lock().unwrap();
        state.closed = true;
        for query in state.slots.values_mut().flatten() {
            if let Some(reply) = query.reply.take() {
                let _ = reply.try_send(Err(reason));
            }
        }
    }
}
impl Drop for Service {
    fn drop(&mut self) {
        let reason = self
            .0
            .control
            .as_ref()
            .and_then(|c| c.failure())
            .map_or(ObserveError::Shutdown, ObserveError::Failed);
        self.close(reason);
    }
}
