//! Live producers rendezvous with the owner. Only the owner touches borrowed
//! schedule metadata or grows the payload and admission domains.
use crate::{NativeClock, PayloadRows};
use boomerang_runtime::diagnostics::{rejection, Event, Scope};
use boomerang_runtime::{
    execution::timing::Clock,
    sched::admission::{AdmissionExt, LiveGate, NativeInput},
    storage::PayloadPool,
};
use boomerang_runtime_types::image::ActionIndex;
use crossbeam_channel::{bounded, never, select_biased, Receiver, SendError, Sender, TrySendError};
use std::sync::{atomic::AtomicBool, Arc};
/// A storage stop requires acknowledgement from the execution owner.
pub(crate) type Background = Option<Arc<AtomicBool>>;
use std::time::{Duration, Instant};

/// Cloneable control for one execution. A regular stop handle keeps an idle execution awake.
/// Transfer it to a worker during initialization. Reactions use their ordered stop capability.
#[derive(Clone)]
pub struct StopHandle(Sender<Background>);

impl StopHandle {
    /// Request the configured stop or failure without waiting for the execution owner.
    /// Repeated requests coalesce. A closed execution rejects further requests.
    pub fn request(&self) -> Result<(), boomerang_runtime::error::ExecutionError> {
        match self.0.try_send(None) {
            Ok(()) | Err(TrySendError::Full(_)) => Ok(()),
            Err(TrySendError::Disconnected(_)) => {
                Err(boomerang_runtime::error::ExecutionError::Platform)
            }
        }
    }
}

/// Tells the execution owner whether to continue input service.
pub(crate) enum InboxStatus {
    /// The owner can poll again after an input, disconnect or timeout.
    Open,
    /// Both input and control receivers are absent.
    Closed,
    /// A producer requested graceful shutdown.
    Stop,
    /// A background service requested a controlled stop.
    Storage(Arc<AtomicBool>),
    /// A background service failed.
    Failed,
}

/// Pairs a destination ordinal and payload with an optional admission reply channel.
struct Request<V>(usize, V, Option<Sender<Result<(), V>>>);

/// A producer for one action in one execution.
pub struct LocalSender<V>(usize, Sender<Request<V>>);
impl<V> Clone for LocalSender<V> {
    fn clone(&self) -> Self {
        Self(self.0, self.1.clone())
    }
}
impl<V> LocalSender<V> {
    /// Transfer ownership only if the execution owner is ready to receive.
    /// The caller does not wait for the subsequent admission decision.
    pub fn try_send(&self, value: V) -> Result<(), V> {
        self.1
            .try_send(Request(self.0, value, None))
            .map_err(|err| err.into_inner().1)
    }

    /// Wait for admission on a producer thread. Never call from a reactor callback.
    pub fn send(&self, value: V) -> Result<(), V> {
        let (tx, rx) = bounded(1);
        if let Err(SendError(Request(_, value, _))) = self.1.send(Request(self.0, value, Some(tx)))
        {
            return Err(value);
        }
        rx.recv().expect("owner completes each accepted rendezvous")
    }
}
/// Takes a reserved sample once after all factories return.
type InitialValue<V> = Box<dyn FnOnce() -> Option<V> + Send>;

/// Per-execution endpoints. Dropping the receiver releases blocked producers.
pub struct LocalInbox<V> {
    /// Output requests do not keep input admission open.
    #[cfg(feature = "output-observation")]
    pub(crate) output: Option<(crate::deployment::output::Service, Receiver<()>)>,
    /// Source for producer handles before startup.
    sender: Option<Sender<Request<V>>>,
    /// Receives input requests on the execution owner.
    receiver: Option<Receiver<Request<V>>>,
    /// Source for stop handles before startup.
    stop: Option<StopHandle>,
    /// Receives shutdown requests independently of input traffic.
    control: Option<Receiver<Background>>,
    /// Keep both endpoints so dropping a background worker cannot signal failure.
    failure: Option<Box<(StopHandle, Receiver<Background>)>>,
    /// Refill indexed inputs between logical scheduler turns.
    #[cfg(feature = "replay")]
    pub(crate) refill: Option<Box<dyn Fn() -> bool + Send + Sync>>,
    /// Maps producer ordinals to validated action indices.
    destinations: Vec<ActionIndex>,
    /// Reserved samples in registration order.
    initial: Vec<(usize, InitialValue<V>)>,
}
impl<V> Default for LocalInbox<V> {
    fn default() -> Self {
        let (tx, rx) = bounded(0);
        Self {
            #[cfg(feature = "output-observation")]
            output: None,
            sender: Some(tx),
            receiver: Some(rx),
            stop: None,
            control: None,
            failure: None,
            #[cfg(feature = "replay")]
            refill: None,
            destinations: Vec::new(),
            initial: Vec::new(),
        }
    }
}
impl<V> LocalInbox<V> {
    /// Register one compiled reactor for passive observation before execution.
    #[cfg(feature = "output-observation")]
    pub fn output_observer(
        &mut self,
        owner: boomerang_runtime_types::image::ReactorIndex,
    ) -> crate::OutputObserver {
        self.output
            .get_or_insert_with(|| {
                let (send, recv) = bounded(1);
                (crate::deployment::output::Service::local(send), recv)
            })
            .0
            .observer(owner)
    }
    /// Reserve one stop request independently of input capacity before execution.
    pub fn stop_handle(&mut self) -> StopHandle {
        self.stop
            .get_or_insert_with(|| {
                let (tx, rx) = bounded(1);
                self.control = Some(rx);
                StopHandle(tx)
            })
            .clone()
    }

    /// Interrupt native execution on background failure without keeping idle input open.
    #[cfg(feature = "replay")]
    pub fn failure_handle(&mut self) -> StopHandle {
        self.failure
            .get_or_insert_with(|| {
                let (tx, rx) = bounded(2);
                Box::new((StopHandle(tx), rx))
            })
            .0
            .clone()
    }

    /// Signal storage pressure without extending the lifetime of live producers.
    #[cfg(feature = "replay")]
    pub fn storage_control(&mut self) -> impl FnOnce(Arc<AtomicBool>) + Send + 'static + use<V> {
        let handle = self.failure_handle();
        move |ack| {
            let _ = handle.0.try_send(Some(ack));
        }
    }

    /// Close admission and release producers waiting for a rendezvous.
    pub(crate) fn close_admission(&mut self) {
        self.receiver = None;
        self.control = None;
    }

    /// Register a blocking logical refill outside dispatch and admission locks.
    #[cfg(feature = "replay")]
    pub fn on_refill(&mut self, refill: impl Fn() -> bool + Send + Sync + 'static) {
        self.refill = Some(Box::new(refill));
    }

    /// Check for a background wake before selecting the execution loop.
    #[cfg(feature = "replay")]
    pub(crate) fn watches_failure(&self) -> bool {
        self.failure.is_some()
    }

    /// Only the failure-aware execution loop calls this method.
    pub(crate) fn failure_wake(&self) -> &Receiver<Background> {
        &self.failure.as_ref().expect("failure handle registered").1
    }

    /// Reports whether a shutdown receiver exists.
    pub(crate) fn has_control(&self) -> bool {
        self.control.is_some()
    }

    /// Register a destination ordinal before binding the validated image.
    pub fn sender(&self, index: usize) -> LocalSender<V> {
        LocalSender(
            index,
            self.sender.as_ref().expect("before execution").clone(),
        )
    }
    /// Reserve one input from an initializer. The callback must never wait for execution.
    pub fn initial(&mut self, index: usize, value: impl FnOnce() -> Option<V> + Send + 'static) {
        self.initial.push((index, Box::new(value)));
    }
    /// Binds destinations and admits reserved samples before startup.
    pub(crate) fn start(
        &mut self,
        actions: Vec<ActionIndex>,
        gate: &mut LiveGate<'_>,
        clock: &NativeClock,
        pool: &mut PayloadPool<V, PayloadRows<V>>,
        scope: Scope<'_>,
    ) -> Result<(), boomerang_runtime::error::ExecutionError> {
        use boomerang_runtime::error::ExecutionError;
        self.destinations = actions;
        self.sender.take();
        self.stop.take();
        // All factories finished. Abort before startup if a reserved sample is missing.
        for (index, take) in std::mem::take(&mut self.initial) {
            let value = take().ok_or_else(|| {
                scope.record(Event::Failure("initial_input"));
                ExecutionError::Invocation
            })?;
            self.admit(index, value, gate, clock, pool, scope)
                .map_err(|_| ExecutionError::Capacity {
                    resource: "initial physical input",
                })?;
        }
        Ok(())
    }
    /// Handles one channel event or timeout with priority for shutdown.
    pub(crate) fn service<const WATCH: bool>(
        &mut self,
        gate: &mut LiveGate<'_>,
        clock: &NativeClock,
        pool: &mut PayloadPool<V, PayloadRows<V>>,
        wait: Option<Option<Instant>>,
        scope: Scope<'_>,
    ) -> InboxStatus {
        if self.receiver.is_none() && self.control.is_none() {
            return InboxStatus::Closed;
        }
        if wait.is_some() {
            scope.record(Event::Lifecycle("waiting_for_input"));
        }
        let timeout = match wait {
            None => Duration::ZERO,
            Some(None) => Duration::MAX,
            Some(Some(end)) => end.saturating_duration_since(Instant::now()),
        };
        // Disable a disconnected lane so it cannot mask a wake on the other lane.
        let no_control = never();
        let no_input = never();
        macro_rules! service {
            ([$($priority:tt)*] $($extra:tt)*) => {select_biased! {
            $($priority)*
            recv(self.control.as_ref().unwrap_or(&no_control)) -> stop => {
                self.control = None;
                if stop.is_ok() {
                    return InboxStatus::Stop;
                }
            }
            recv(self.receiver.as_ref().unwrap_or(&no_input)) -> request => match request {
                Ok(Request(index, value, reply)) => {
                    let result = self.admit(index, value, gate, clock, pool, scope);
                    if let Some(reply) = reply {
                        let _ = reply.send(result);
                    }
                }
                Err(_) => self.receiver = None,
            },
            $($extra)*
            default(timeout) => {}
        }}
        }
        macro_rules! poll {
            ($($extra:tt)*) => {
                if WATCH {
                    let failed = &self.failure.as_ref().unwrap().1;
                    service!([recv(failed) -> signal => return match signal { Ok(Some(ack)) => InboxStatus::Storage(ack), _ => InboxStatus::Failed },] $($extra)*);
                } else {
                    service!([] $($extra)*);
                }
            };
        }
        #[cfg(feature = "output-observation")]
        if let Some((_, wake)) = &self.output {
            poll!(recv(wake) -> _ => {},);
            return InboxStatus::Open;
        }
        poll!();
        InboxStatus::Open
    }
    /// Publishes a timestamped input or returns the rejected payload.
    fn admit(
        &self,
        index: usize,
        value: V,
        gate: &mut LiveGate<'_>,
        clock: &NativeClock,
        pool: &mut PayloadPool<V, PayloadRows<V>>,
        scope: Scope<'_>,
    ) -> Result<(), V> {
        let Some(&action) = self.destinations.get(index) else {
            return Err(value);
        };
        let reject = |reason| scope.record(Event::Rejected { action, reason });
        if !pool.reserve_payloads(1) || gate.ensure_free().is_err() {
            reject("capacity");
            return Err(value);
        }
        let token = match gate.reserve(action) {
            Ok(token) => token,
            Err(error) => {
                reject(rejection(error));
                return Err(value);
            }
        };
        let payload = match pool.insert(value) {
            Ok(handle) => handle,
            Err((_, value)) => {
                gate.cancel(token).expect("unused reservation");
                reject("capacity");
                return Err(value);
            }
        };
        let payload = match clock.clone().sample() {
            Ok(capture) => match gate.publish(
                token,
                NativeInput {
                    action,
                    capture,
                    payload,
                },
            ) {
                Ok(()) => return Ok(()),
                Err((error, input)) => {
                    reject(rejection(error));
                    input.payload
                }
            },
            Err(_) => {
                reject("clock");
                payload
            }
        };
        gate.cancel(token).expect("unpublished reservation");
        Err(pool.take(payload).expect("producer owns rejected payload"))
    }
}

#[cfg(feature = "replay")]
#[test]
fn failure_wakes_an_input_wait_without_extending_producer_lifetime() {
    use boomerang_runtime::time::ExecutionEpoch;
    let epoch = ExecutionEpoch(1);
    let clock = NativeClock::new().bind(epoch);
    let mut gate = LiveGate::new(crate::test_support::images::native(), epoch).unwrap();
    let mut pool = PayloadPool::new(epoch, PayloadRows::new(1, None).unwrap()).unwrap();
    let scope = Scope::default();
    let mut inbox = LocalInbox::<()>::default();
    let producer = inbox.sender(0);
    let failure = inbox.failure_handle();
    inbox
        .start(
            vec![ActionIndex::new(0)],
            &mut gate,
            &clock,
            &mut pool,
            scope,
        )
        .unwrap();
    let mut service = || {
        inbox.service::<true>(
            &mut gate,
            &clock,
            &mut pool,
            Some(Some(Instant::now() + Duration::from_secs(2))),
            scope,
        )
    };
    let worker = failure.clone();
    std::thread::scope(|threads| {
        threads.spawn(move || worker.request().unwrap());
        assert!(matches!(service(), InboxStatus::Failed));
    });
    drop(producer);
    let deadline = Instant::now() + Duration::from_secs(2);
    while !matches!(service(), InboxStatus::Closed) {
        assert!(Instant::now() < deadline, "failure handle kept input open");
    }
    drop(failure);
}
