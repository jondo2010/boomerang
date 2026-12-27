//! Compiler-generated construction of a complete local deployment through the platform's startup phases.
//!
//! [`PrepareDeployment::prepare`] validates storage and retains one `PreparedParts` owner per selected Enclave.
//! Application startup transfers the complete aggregate to its platform runner, optionally after replacing authored state factories.
//! [`PreparedDeployment`] enumerates the exact checked membership and transfers each owner through the platform's [`EnclaveRegistrar`] implementation.
//! [`PreparedEnclave`] separates the retained machine from the binding resource recipe without reconstructing either owner.
//! The adapter moves that recipe to the assigned execution context before it prepares additional backing.
//!
//! Every Enclave completes resource preparation before the adapter supplies an initialization context.
//! [`InitializeEnclave`] then invokes the selected state factories and attaches the compiler-selected peer destinations.
//! The platform releases reaction execution only after every initializer completes.
//!
//! `boomerang_codegen` implements the aggregate contract on `DeploymentParts` and phased Enclave contracts on `PreparedParts`.
//! These traits require no allocator, native thread, platform lock, or `Send` bound.
//! Hosted registration adds its own transfer bounds. Constrained adapters retain their own execution and storage choices.

use crate::{
    error::{ExecutionError, SetupError},
    execution::{
        application::{ApplicationDefinition, DefinedResources, InitializationContext},
        driver::Bindings,
        setup::ExecutionProfile,
    },
    time::ExecutionEpoch,
};
use boomerang_runtime_types::image::LocalScheduleView;

/// Platform types shared by every member of a local deployment.
pub trait DeploymentRegistrar {
    /// Configuration shared by all Enclave registrations, such as a clock with one execution origin.
    type Configuration;
    /// Registration failure that prevents deployment startup.
    type Error;
}

/// Platform registration of one compiler-selected Enclave with deferred construction type `P`.
///
/// Platform adapters implement this trait. Generated aggregate construction calls it once for each compiled member.
/// Registration retains resources and factories without starting execution or invoking authored constructors.
/// Platform-specific transfer bounds belong on the adapter implementation.
pub trait EnclaveRegistrar<P: PreparedEnclave>: DeploymentRegistrar {
    /// Prepared external input endpoint for this Enclave.
    type Inputs;

    /// Retains `parts` with the platform's deployment-wide `configuration` before any worker starts.
    fn register_enclave(
        &mut self,
        parts: P,
        configuration: &Self::Configuration,
    ) -> Result<Self::Inputs, Self::Error>;
}

/// Platform registration with compiler-selected lane and per-lane command storage.
pub trait ParallelEnclaveRegistrar<P: PreparedEnclave, const LANES: usize, const JOURNAL: usize>:
    DeploymentRegistrar
{
    /// Prepared external input endpoint for this Enclave.
    type Inputs;

    /// Retains the Enclave before startup with the caller's worker limit.
    fn register_parallel_enclave(
        &mut self,
        parts: P,
        configuration: &Self::Configuration,
        worker_limit: u32,
    ) -> Result<Self::Inputs, Self::Error>;
}

/// Generated Enclave parts that select concrete parallel storage on a platform registrar.
pub trait PreparedParallelEnclave<R: DeploymentRegistrar>: PreparedEnclave {
    /// Prepared external input endpoint returned by the platform.
    type Inputs;

    /// Registers these parts with the generated capacities and the caller's worker limit.
    fn register_parallel(
        self,
        registrar: &mut R,
        configuration: &R::Configuration,
        worker_limit: u32,
    ) -> Result<Self::Inputs, R::Error>;
}

/// Preparation of a compiled local deployment with its default state factories.
pub trait PrepareDeployment: Sized {
    /// Validates the deployment for `profile` and reserves resources before any state factory runs.
    fn prepare(profile: ExecutionProfile) -> Result<Self, SetupError<'static>>;
}

/// Replacement of a prepared deployment's deferred state factories.
pub trait WithStateFactories<F> {
    /// Prepared parts that retain the replacement factories and existing resources.
    type Parts;

    /// Transfers the resources to the new parts without invoking either set of factories.
    fn with_state_factories(self, factories: F) -> Self::Parts;
}

/// Complete compiler-selected local deployment, consumed through platform registrar `R`.
///
/// `boomerang_codegen` implements this trait on generated `DeploymentParts` types.
/// Application code transfers the complete owner to its platform runner without enumerating Enclaves.
/// Generated implementations retain concrete member types and resolve no topology at runtime.
pub trait PreparedDeployment<R: DeploymentRegistrar>: Sized {
    /// Generated external input exports named by authored component and action paths.
    type Inputs;

    /// Return the execution epoch shared by all prepared Enclaves before registration.
    fn epoch(&self) -> ExecutionEpoch;

    /// Calls `visit` once for each retained member's exact checked schedule before registration.
    /// Adapters use these borrowed images to validate complete membership before execution starts.
    fn visit_enclaves(&self, visit: impl FnMut(LocalScheduleView<'static>));

    /// Moves every retained Enclave into `registrar` with the shared platform `configuration`.
    /// An error prevents execution of the entire compiled deployment.
    fn register(
        self,
        registrar: &mut R,
        configuration: &R::Configuration,
    ) -> Result<Self::Inputs, R::Error>;
}

/// Retained execution storage and deferred binding preparation for one compiled Enclave.
///
/// `boomerang_codegen` implements this trait on generated `PreparedParts`, including parts with custom state factories.
/// Application code passes those parts to an adapter instead of implementing this trait.
pub trait PreparedEnclave: Sized {
    /// Definition that supplies this Enclave's checked schedule and storage types.
    type Definition: ApplicationDefinition;
    /// Existing callback storage and deferred state factories transferred to the assigned execution context.
    type BindingResources;
    /// Complete binding resources, including source lease pools, retained behind the resource barrier.
    type PreparedResources;

    /// Separates retained execution storage from the binding recipe without allocation or authored initialization.
    fn into_parts(self) -> (DefinedResources<Self::Definition>, Self::BindingResources);

    /// Completes the binding recipe on the assigned execution context before any authored state factory executes.
    ///
    /// `binding_resources` comes from this owner's `into_parts` call.
    /// `epoch` identifies the deployment execution and must match the retained machine.
    /// Generated implementations create each required outbound pool through the selected platform storage policy.
    /// An error prevents the deployment from entering authored initialization.
    fn prepare_bindings(
        binding_resources: Self::BindingResources,
        epoch: ExecutionEpoch,
    ) -> Result<Self::PreparedResources, ExecutionError>;
}

/// Generated state initialization and local peer attachment using platform destination resolver `R`.
///
/// `boomerang_codegen` implements this trait on the same `PreparedParts` type as [`PreparedEnclave`].
/// The adapter calls it after the deployment resource barrier and local identity validation.
/// Generated implementations invoke retained state factories and resolve the outbound connections from the compiled topology.
pub trait InitializeEnclave<R>: PreparedEnclave {
    /// Concrete callback owner, including typed route publishers when the Enclave has outbound connections.
    type Bindings: Bindings<()>;

    /// Consumes prepared binding resources after every Enclave completes resource preparation.
    ///
    /// `binding_resources` is the successful result of `prepare_bindings` on this execution context.
    /// `initialization` is the shared runtime's validated permission to invoke generated state factories.
    /// `resolver` supplies concrete destination gates and signals for compiler-selected peers.
    /// A resolver error fails startup before reaction execution begins.
    fn initialize_bindings(
        binding_resources: Self::PreparedResources,
        initialization: &InitializationContext,
        resolver: &R,
    ) -> Result<Self::Bindings, ExecutionError>;
}
