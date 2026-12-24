//! RP2350 placement of one compiled deployment on two Embassy executors.
#![deny(clippy::missing_docs_in_private_items)]

use crate::{
    generated::{sink, source},
    sink_state, source_state, Leases, Parts, LEASE_SLOTS, PROFILE,
};
use boomerang_embassy::{
    EmbassyDeployment, EmbassyLeaseBacking, RouteDestination, SharedIngress, SharedIngressBacking,
};
use boomerang_runtime::{
    error::ExecutionError,
    execution::application::{ApplicationDefinition, DefinedResources},
};
use embassy_rp::{
    executor::Executor,
    multicore::{spawn_core1, Stack},
    peripherals::{CORE1, PIN_14},
    Peri,
};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, signal::Signal};
use embassy_time::Instant;
use static_cell::StaticCell;

/// Compiled Enclave assigned to core0.
type Source = source::Definition<Leases>;
/// Compiled Enclave assigned to core1.
type Sink = sink::Definition<Leases>;
/// Canonical ingress backing generated for the Sink.
type SinkGate = <Sink as ApplicationDefinition>::Gate;
/// Prepared core1 machine paired with its shared ingress.
type SinkResources = DefinedResources<Sink, SharedIngress<SinkGate>>;
/// Shared control for the two compiled members.
type Deployment = EmbassyDeployment<2>;

/// Core1's reserved stack and Embassy executor.
static STACK: StaticCell<Stack<65536>> = StaticCell::new();
/// Native executor installed on core1.
static EXECUTOR: StaticCell<Executor> = StaticCell::new();
/// Stable coordinator and member signals.
static DEPLOYMENT: StaticCell<Deployment> = StaticCell::new();
/// Fixed payload lease backing for the one compiled route.
static ROUTE_PAYLOADS: StaticCell<EmbassyLeaseBacking<bool, LEASE_SLOTS>> = StaticCell::new();
/// Stable canonical ingress backing for the routed Sink.
static SINK_INGRESS: StaticCell<SharedIngressBacking<SinkGate>> = StaticCell::new();
/// Acknowledges whether the platform launched the core1 application task.
static LAUNCHED: Signal<CriticalSectionRawMutex, bool> = Signal::new();
/// Acknowledges that the core1 worker returned after application cleanup.
static SINK_DONE: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// Prepares the compiled parts, launches core1, and waits for both members to stop.
pub(super) async fn run(
    parts: Parts,
    origin: Instant,
    core: Peri<'static, CORE1>,
    pin: Peri<'static, PIN_14>,
) -> Result<(), ExecutionError> {
    let deployment = DEPLOYMENT.init(Deployment::new(
        PROFILE.epoch,
        [
            Source::schedule().enclave().enclave_id(),
            Sink::schedule().enclave().enclave_id(),
        ],
    )?);
    let mut sink_ingress = None;
    let sink_resources = parts.sink.execution_resources.map_gate(|gate| {
        let backing = SINK_INGRESS.init(SharedIngressBacking::new(gate));
        sink_ingress = Some(&*backing);
        Ok(backing.handle())
    })?;
    let sink_ingress = sink_ingress.expect("mapped Sink ingress");
    let destination = RouteDestination::<Sink>::new(
        sink_ingress.handle(),
        deployment.signal::<Sink>()?,
        PROFILE.epoch,
    )?;
    let pool = ROUTE_PAYLOADS
        .init(EmbassyLeaseBacking::new(PROFILE.epoch)?)
        .bind()?;
    deployment.prepared()?;

    let stack = STACK.init_with(Stack::new);
    let sink_binding = parts.sink.binding_resources;
    let deployment: &'static Deployment = deployment;
    spawn_core1(core, stack, move || {
        EXECUTOR.init(Executor::new()).run(|spawner| {
            match sink_worker(pin, origin, sink_resources, sink_binding, deployment) {
                Ok(token) => {
                    spawner.spawn(token);
                    if let Err(error) = deployment.launched() {
                        deployment.fail_launch::<Sink>(error);
                    }
                    LAUNCHED.signal(true);
                }
                Err(_) => {
                    deployment.fail_launch::<Sink>(ExecutionError::Platform);
                    LAUNCHED.signal(false);
                }
            }
        });
    });
    if !LAUNCHED.wait().await {
        sink_ingress.retire();
        return Err(ExecutionError::Platform);
    }

    let source = deployment
        .run_member(parts.source.execution_resources, origin, |initialization| {
            parts
                .source
                .binding_resources
                .try_initialize(
                    initialization,
                    source::StateFactories {
                        state_source: |()| Ok(source_state()),
                    },
                    source::LeasePools {
                        source__Source_2foutput: pool,
                    },
                )?
                .bind_routes(&destination)
        })
        .await;
    SINK_DONE.wait().await;
    sink_ingress.retire();
    deployment.finish()?;
    source
}

/// Connects the typed Sink worker to the core1 executor.
#[embassy_executor::task]
async fn sink_worker(
    pin: Peri<'static, PIN_14>,
    origin: Instant,
    resources: SinkResources,
    bindings: sink::BindingResources<Leases>,
    deployment: &'static Deployment,
) {
    let _result = deployment
        .run_member(resources, origin, |initialization| {
            bindings.try_initialize(
                initialization,
                sink::StateFactories {
                    state_sink: move |()| Ok(sink_state(pin)),
                },
            )
        })
        .await;
    SINK_DONE.signal(());
}
