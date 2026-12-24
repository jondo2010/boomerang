//! Connect typed local and network routes to each retained machine. No scheduler work occurs on the I/O thread.

use super::{FederateError, Output, Session};
use crate::NativeClock;
use boomerang_runtime::{
    error::ExecutionError,
    execution::{
        application::{
            Application, ApplicationDefinition, DefinedInstance, Enclave, IngressEnclave,
        },
        driver::{Bindings, DriverStep},
        failure::{DeterministicSignal, WaitRegistration},
        ingress::{IngressBinding, IngressGate},
        setup::Pacing,
    },
    sched::{
        lifecycle::StopRequest,
        machine::Terminal,
        routes::{publish_progress, seal_route, submit_logical, RouteProgress},
    },
    time::Tag,
};
use boomerang_runtime_types::image::{PortIndex, RouteIndex, RtiRouteIndex};
use std::{
    sync::mpsc::{sync_channel, Receiver, TryRecvError},
    time::Duration,
};

/// A generated Enclave retains the same machine across every grant.
type Instance<D, B> =
    DefinedInstance<D, NativeClock, DeterministicSignal, <D as ApplicationDefinition>::Gate, B>;

/// Typed input decoder selected by the generated endpoint.
type Decode<V> = Box<dyn FnMut(&[u8], &mut [u8]) -> Result<V, FederateError>>;

/// Pair two generated endpoints. A local route carries at most one lease per tag.
/// The member drains this slot before the source can execute the next tag.
pub fn local_route<T: 'static, V: 'static>(
    source: RouteIndex,
    destination: RouteIndex,
    retain: fn(PortIndex, &T) -> Result<V, ExecutionError>,
) -> (Output<T>, Input<V>) {
    let (tx, rx) = sync_channel(1);
    let output = Output::local(
        source,
        Box::new(move |tag, port, payload| {
            tx.try_send((tag, retain(port, payload)?))
                .map_err(|_| ExecutionError::Timing)
        }),
    );
    (output, Input::bind(destination, Origin::Local(rx)))
}

/// Transport selected for an inbound route.
enum Origin<V> {
    /// Only network inputs have a wire key and a decoder.
    Network {
        /// Deployment-wide channel key.
        wire: RtiRouteIndex,
        /// Decode into the destination lease pool.
        decode: Decode<V>,
    },
    /// Single transfer slot for the source tag. The value carries its destination tag.
    Local(#[doc = "Retained value and publication tag."] Receiver<(Tag, V)>),
}

/// Local route state. Only the scheduler stores admitted values and their tags.
pub struct Input<V> {
    /// Scheduler admission key.
    local: RouteIndex,
    /// Typed local slot or network decoder.
    origin: Origin<V>,
    /// Strict order for data, progress and final closure.
    sequence: u64,
    /// Each route admits at most one value per tag.
    last: Option<Tag>,
}

impl<V> Input<V> {
    /// Expose only the route identity for registration checks.
    pub(super) fn endpoint(&self) -> super::preflight::Endpoint {
        let wire = match self.origin {
            Origin::Network { wire, .. } => Some(wire),
            Origin::Local(_) => None,
        };
        (
            self.local,
            boomerang_runtime_types::image::RouteDirection::Inbound,
            wire,
        )
    }

    /// Bind one inbound route to its typed decoder and destination lease pool.
    pub fn new(
        local: RouteIndex,
        wire: RtiRouteIndex,
        decode: impl FnMut(&[u8], &mut [u8]) -> Result<V, FederateError> + 'static,
    ) -> Self {
        Self::bind(
            local,
            Origin::Network {
                wire,
                decode: Box::new(decode),
            },
        )
    }

    /// Both transports use the same ordered scheduler admission path.
    fn bind(local: RouteIndex, origin: Origin<V>) -> Self {
        Self {
            local,
            origin,
            sequence: 0,
            last: None,
        }
    }

    /// Allocate the next gate operation in arrival order.
    fn advance(&mut self) -> Result<u64, ExecutionError> {
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or(ExecutionError::StaleIdentity)?;
        Ok(self.sequence)
    }

    /// The grant and local execution order exclude further input through this tag.
    fn authorize<G: IngressGate>(
        &mut self,
        gate: &mut G,
        signal: &DeterministicSignal,
        tag: Tag,
    ) -> Result<(), ExecutionError> {
        let after = tag
            .shutdown_successor()
            .map_err(|_| ExecutionError::Timing)?;
        publish_progress(
            gate,
            signal,
            self.local,
            self.advance()?,
            RouteProgress::Earliest(after),
        )
    }

    /// Admit the typed value before its destination executes.
    fn admit<G: IngressGate<Value = V>>(
        &mut self,
        gate: &mut G,
        signal: &DeterministicSignal,
        tag: Tag,
        value: V,
    ) -> Result<(), FederateError> {
        if self.last.is_some_and(|previous| tag <= previous) {
            return Err(FederateError::Protocol("non-increasing input tag"));
        }
        submit_logical(gate, signal, self.local, self.advance()?, tag, value)
            .map_err(|reject| reject.cause)?;
        self.last = Some(tag);
        Ok(())
    }
}

/// Local work retired by a single machine at the selected tag.
pub(super) struct Retirement {
    /// Earliest queued or staged successor.
    pub(super) next: Option<Tag>,
    /// Shortest graceful stop delay requested by this Enclave at the retired tag.
    pub(super) stop_delay: Option<Duration>,
    /// The Enclave has inbound network routes or published a payload at this tag.
    pub(super) needs_completion: bool,
}

/// All applications in this session share the native clock and signal types.
type NativeEnclave = dyn IngressEnclave<Clock = NativeClock, Signal = DeterministicSignal>;

/// Keep typed endpoints beside the scheduler when a member mixes application types.
pub(super) trait RoutedEnclave {
    /// Borrow the scheduler for deployment control without access to typed bindings.
    fn application(&mut self) -> &mut NativeEnclave;
    /// Remaining physical wait for this Enclave.
    fn wait(&self, tag: Tag) -> Duration;
    /// Transfer a routed payload through its registered input slot.
    fn admit(&mut self, slot: usize, tag: Tag, bytes: &[u8]) -> Result<(), FederateError>;
    /// Admit a retained lease and return its compiled destination tag.
    fn receive_local(&mut self, slot: usize) -> Result<Option<Tag>, FederateError>;
    /// Include admitted local deliveries in the stop floor. The RTI tracks network deliveries.
    fn safe_stop_tag(&mut self) -> Result<Tag, ExecutionError>;
    /// Execute through cleanup at the selected tag.
    fn execute(&mut self, session: &mut Session<'_>, tag: Tag)
        -> Result<Retirement, FederateError>;
    /// Seal all incoming routes after confirmed upstream completion.
    fn seal(&mut self) -> Result<(), ExecutionError>;
    /// Copy available effects before dropping the application.
    fn retain(&self, row: &mut crate::EnclaveReport);
}

/// The member chooses the minimum candidate across its retained Enclaves.
pub(super) struct Scheduled {
    /// Concrete machine and typed endpoints.
    pub(super) node: Box<dyn RoutedEnclave>,
    /// Input slots to drain before executing this Enclave at the source tag.
    pub(super) immediate: Vec<usize>,
    /// First outstanding tag for this machine.
    pub(super) next: Option<Tag>,
}

/// Keep the concrete application type for ordinary execution turns.
struct HostedEnclave<D: ApplicationDefinition, B>
where
    D::Gate: IngressGate,
{
    /// The only mutation owner for this machine.
    app: Instance<D, B>,
    /// Each inbound route retains its own sequence and admission history.
    inputs: Vec<Input<<D::Gate as IngressGate>::Value>>,
    /// Physical release policy.
    pacing: Pacing,
    /// Generated outbound bindings require an authorization scope.
    run: RunTag<D, B>,
}

/// Adapter for a source, relay or destination.
type RunTag<D, B> =
    fn(&mut Session<'_>, &mut Instance<D, B>, Tag) -> Result<Retirement, FederateError>;

impl<D, B> RoutedEnclave for HostedEnclave<D, B>
where
    D: ApplicationDefinition,
    D::Gate: IngressGate,
    B: Bindings<()> + IngressBinding<<D::Gate as IngressGate>::Value> + 'static,
{
    fn application(&mut self) -> &mut NativeEnclave {
        &mut self.app
    }
    fn wait(&self, tag: Tag) -> Duration {
        match self.pacing {
            Pacing::Native => tag
                .offset()
                .saturating_sub(self.app.clock().origin().elapsed()),
            Pacing::Logical => Duration::ZERO,
        }
    }
    fn admit(&mut self, slot: usize, tag: Tag, bytes: &[u8]) -> Result<(), FederateError> {
        let input = &mut self.inputs[slot];
        let Origin::Network { decode, .. } = &mut input.origin else {
            return Err(FederateError::Protocol("unexpected local route"));
        };
        let value = decode(bytes, &mut vec![0; bytes.len()])?;
        self.app
            .with_ingress(|gate, signal| input.admit(gate, signal, tag, value))
    }
    fn receive_local(&mut self, slot: usize) -> Result<Option<Tag>, FederateError> {
        let input = &mut self.inputs[slot];
        let Origin::Local(rx) = &input.origin else {
            return Err(FederateError::Protocol("unexpected network route"));
        };
        let (tag, value) = match rx.try_recv() {
            Ok(delivery) => delivery,
            Err(TryRecvError::Empty) => return Ok(None),
            Err(TryRecvError::Disconnected) => return Err(ExecutionError::Timing.into()),
        };
        self.app
            .with_ingress(|gate, signal| input.admit(gate, signal, tag, value))?;
        Ok(Some(tag))
    }
    fn safe_stop_tag(&mut self) -> Result<Tag, ExecutionError> {
        let floor = self.app.safe_stop_tag()?;
        let latest = self
            .inputs
            .iter()
            .filter(|input| matches!(input.origin, Origin::Local(_)))
            .filter_map(|input| input.last)
            .max();
        match latest {
            Some(tag) if tag >= floor => {
                tag.shutdown_successor().map_err(|_| ExecutionError::Timing)
            }
            _ => Ok(floor),
        }
    }
    fn execute(
        &mut self,
        session: &mut Session<'_>,
        tag: Tag,
    ) -> Result<Retirement, FederateError> {
        let routes = D::schedule().enclave().routes();
        for input in &mut self.inputs {
            // The gate already excludes arrivals before this route's first possible tag.
            if tag.offset() < Duration::from_nanos(routes[input.local].delay_nanos()) {
                continue;
            }
            self.app
                .with_ingress(|gate, signal| input.authorize(gate, signal, tag))?;
        }
        let mut result = (self.run)(session, &mut self.app, tag)?;
        result.needs_completion |= self
            .inputs
            .iter()
            .any(|input| matches!(input.origin, Origin::Network { .. }));
        Ok(result)
    }
    fn seal(&mut self) -> Result<(), ExecutionError> {
        for input in &mut self.inputs {
            self.app.with_ingress(|gate, signal| {
                seal_route(gate, signal, input.local, input.advance()?)
            })?;
        }
        Ok(())
    }
    fn retain(&self, row: &mut crate::EnclaveReport) {
        row.effects =
            crate::EnclaveReport::collect_effects::<D>(|reactor| self.app.direct_effects(reactor));
    }
}

/// Defer every scheduler turn until all local and remote applications are ready.
pub(super) fn register<D, B>(
    session: &mut Session<'_>,
    mut app: Instance<D, B>,
    next: Option<Tag>,
    inputs: Vec<Input<<D::Gate as IngressGate>::Value>>,
    pacing: Pacing,
    run: RunTag<D, B>,
) -> Result<(), FederateError>
where
    D: ApplicationDefinition,
    D::Gate: IngressGate,
    B: Bindings<()> + IngressBinding<<D::Gate as IngressGate>::Value> + 'static,
{
    app.delegate_lifecycle();
    app.yield_after_tag();
    let owner = session.nodes.len();
    let mut immediate = Vec::new();
    let routes = D::schedule().enclave().routes();
    for (slot, input) in inputs.iter().enumerate() {
        match input.origin {
            Origin::Network { wire, .. } => {
                if session.inbound.insert(wire, (owner, slot)).is_some() {
                    return Err(FederateError::Protocol("duplicate inbound route"));
                }
                tracing::debug!(target:"boomerang::coordination", event="coordination.input.bound", run=session.diagnostics.run_id(),
                    coordination=session.identity.bytes().as_slice(),federate=session.member.as_u32(),
                    enclave=D::schedule().enclave().enclave_id().as_str(),
                    route=wire.as_u32(),local_route=input.local.as_u32());
            }
            Origin::Local(_) if routes[input.local].delay_nanos() == 0 => immediate.push(slot),
            Origin::Local(_) => session.delayed.push((owner, slot)),
        }
    }
    session.nodes.push(Scheduled {
        next,
        immediate,
        node: Box::new(HostedEnclave::<D, B> {
            app,
            inputs,
            pacing,
            run,
        }),
    });
    Ok(())
}

/// Only a terminal scheduler step supplies terminal evidence.
fn step<A: IngressEnclave + ?Sized>(
    session: &mut Session<'_>,
    app: &mut A,
) -> Result<DriverStep, FederateError> {
    let step = app.step_with_ingress()?;
    if let DriverStep::Terminal(terminal) = &step {
        session
            .report
            .enclaves
            .entry(app.enclave())
            .or_default()
            .terminal = Some(*terminal);
    }
    Ok(step)
}

/// Retire local work through tag cleanup before exposing cumulative completion.
pub(super) fn execute_tag(
    session: &mut Session<'_>,
    app: &mut impl IngressEnclave<Clock = NativeClock>,
    tag: Tag,
) -> Result<Retirement, FederateError> {
    let mut stop_delay: Option<Duration> = None;
    loop {
        let step = step(session, app)?;
        match app.take_authored_stop() {
            Some(StopRequest::Graceful { delay }) => {
                stop_delay = Some(stop_delay.map_or(delay, |old| old.min(delay)));
            }
            Some(StopRequest::Abort) => {
                return Err(FederateError::Protocol("reaction requested abort"))
            }
            None => {}
        }
        resume(step, app.clock(), app.diagnostic_scope())?;
        if let Some((retired, next)) = app.retired_tag() {
            if retired == tag {
                return Ok(Retirement {
                    next,
                    stop_delay,
                    needs_completion: false,
                });
            }
            if retired > tag {
                return Err(ExecutionError::Timing.into());
            }
        }
    }
}

/// Drive local shutdown after all authorized inputs have drained.
pub(super) fn shutdown(
    session: &mut Session<'_>,
    app: &mut NativeEnclave,
) -> Result<(), FederateError> {
    loop {
        match step(session, app)? {
            DriverStep::Terminal(Terminal::Graceful) => return Ok(()),
            step => resume(step, app.clock(), app.diagnostic_scope())?,
        }
    }
}

/// Retry the retained invocation only after its native release.
fn resume(
    step: DriverStep,
    clock: &NativeClock,
    scope: boomerang_runtime::diagnostics::Scope<'_>,
) -> Result<(), FederateError> {
    match step {
        DriverStep::Continue
        | DriverStep::Pending {
            registration: WaitRegistration::Ready,
            ..
        } => Ok(()),
        DriverStep::Pending { wait, .. } if let Some(release) = wait.physical_release => {
            Ok(clock.wait_in(release, scope)?)
        }
        DriverStep::Terminal(Terminal::Failed(error)) => Err(error.into()),
        _ => Err(FederateError::Protocol(
            "unexpected wait or terminal scheduler state",
        )),
    }
}
