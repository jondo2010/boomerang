//! This concrete application chooses native execution for the common generated parts.
//!
//! Preparation validates both Enclaves before any authored state exists.
//! Registration moves the actual prepared machines into the native deployment runner.
//! Worker resource constructors create lease backing before the factory barrier.
//! Factories then initialize states and attach the prepared Source-to-Sink destination.
use crate::{consumer, generated, producer};
use boomerang_hosted::{
    DeploymentRunner, ExecutionOptions, HostedFailure, NativeClock, NativeLeaseStorage, SharedGate,
    WorkerInputs,
};
use boomerang_runtime::execution::application::ApplicationDefinition;
use boomerang_runtime::execution::deployment::{PrepareDeployment, WithStateFactories};

pub type Leases = NativeLeaseStorage<32>;
pub type SourceInputs = generated::DeploymentInputs<
    Leases,
    WorkerInputs<
        SharedGate<<generated::source::Definition<Leases> as ApplicationDefinition>::Gate>,
    >,
>;
pub use crate::profile;
pub fn assemble(
    source: impl FnOnce() -> producer::SourceState + Send + 'static,
    sink: impl FnOnce() -> consumer::SinkState + Send + 'static,
) -> Result<(DeploymentRunner, SourceInputs, NativeClock), HostedFailure> {
    let profile = profile();
    let parts = generated::DeploymentParts::<Leases>::prepare(profile).unwrap();
    let clock = NativeClock::new();
    let mut runner = DeploymentRunner::new(ExecutionOptions::default());
    let source_inputs = runner.add_prepared_deployment(
        parts.with_state_factories(generated::StateFactories {
            state_source: source,
            state_sink: sink,
        }),
        clock.clone(),
    )?;
    Ok((runner, source_inputs, clock.bind(profile.epoch)))
}
