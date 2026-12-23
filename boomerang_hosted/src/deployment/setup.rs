//! Deferred binding construction for one Enclave worker's two startup phases.
//!
//! Custom platform assembly creates a [`BindingSetup`] when it registers explicit execution resources.
//! Generated whole-Enclave registration constructs its own setup from the shared compiler-generated construction traits.
//! The setup retains constructors; its methods execute no application code.
//! The worker first prepares binding storage, such as payload lease pools.
//! Every worker completes that phase before any worker initializes authored state and callback bindings.
//! The second constructor also receives [`FactoryContext`] for generated peer route attachment.
//! [`FactoryContext::initialization`] supplies the borrowed shared context required by generated state initialization.
//! All workers finish initialization before reactions start or external input exports become available.
//!
//! The resource constructor returns `Result<R, ExecutionError>`, where application wiring chooses `R`.
//! The worker retains a successful `R` until every worker completes resource preparation.
//! It then moves that value unchanged into the binding initializer's second argument.
//! `R` can be one object, a tuple, or a named application struct.
//! The runtime does not inspect its contents.
//!
//! Registration transfers the constructors to the worker, so both closures require `Send + 'static`.
//! Their results remain on that worker and require no `Send` implementation.
//! This type stores concrete closures without boxing or additional allocation.

use super::input::FactoryContext;
use boomerang_runtime::{error::ExecutionError, time::ExecutionEpoch};

/// Named resource preparation and binding initialization constructors for one Enclave.
///
/// Create a setup through [`Self::prepare_resources`].
/// Supply its second phase through [`Self::initialize_bindings`].
/// Pass the completed setup to [`super::DeploymentRunner::add_with_binding_setup`].
/// The deployment executes both constructors on the assigned worker, separated by the shared resource barrier.
pub struct BindingSetup<PrepareResources, InitializeBindings = ()> {
    /// Creates worker-local binding storage before any authored state initializer executes.
    pub(super) prepare_resources: PrepareResources,
    /// Consumes that storage after every worker completes resource preparation.
    pub(super) initialize_bindings: InitializeBindings,
}

impl<PrepareResources> BindingSetup<PrepareResources> {
    /// Retains the constructor for worker-local binding resources.
    ///
    /// The worker calls `prepare_resources(epoch)` before the deployment's resource barrier.
    /// `epoch` identifies the execution shared by all registered Enclaves.
    /// This method retains the closure without calling it.
    ///
    /// # Resource handoff
    ///
    /// Application wiring chooses the closure's success type `R`.
    /// `Ok(resources)` supplies the value that the worker retains until every worker completes resource preparation.
    /// It then moves `resources` unchanged into the second argument of the closure supplied through [`Self::initialize_bindings`].
    /// The runtime does not inspect or unpack this value.
    ///
    /// For example, a Source Enclave can return `Ok((binding_resources, output_pool))`:
    ///
    /// - `binding_resources` holds generated payload slots and the callback journal from `DeploymentParts::prepare`.
    /// - `output_pool` is a platform lease pool that this constructor creates for Source's outbound port values.
    ///
    /// The initializer receives the pair through `|context, (binding_resources, output_pool)|`.
    /// It consumes both objects when it constructs the generated callback bindings.
    /// Generated initialization requires `context.initialization()`, available only in the second callback.
    /// A Sink with no outbound pool can return only `Ok(binding_resources)`.
    /// A named struct can replace the tuple without changing the handoff protocol.
    /// A constructor that needs no handoff value can return `Ok(())`.
    ///
    /// `Err(error)` fails worker preflight and prevents authored state initialization.
    pub fn prepare_resources<R>(prepare_resources: PrepareResources) -> Self
    where
        PrepareResources: FnOnce(ExecutionEpoch) -> Result<R, ExecutionError>,
    {
        Self {
            prepare_resources,
            initialize_bindings: (),
        }
    }

    /// Completes the setup with its authored state and callback binding constructor.
    ///
    /// The worker calls `initialize_bindings(context, binding_resources)` after every worker prepares its resources.
    /// `context` identifies this worker's Enclave and implements the shared `RouteResolver` trait for prepared peers.
    /// `binding_resources` is the first constructor's result from this same worker.
    /// Its type is exactly `R`; this initializer chooses how to destructure it.
    /// The returned bindings can include generated route publishers and worker-local authored state.
    /// Call generated `bindings.bind_routes(&context)` to attach the compiled connections without selecting peers again.
    /// This method retains the closure without calling either constructor.
    ///
    /// [`FactoryContext::initialization`] supplies the shared runtime context required by generated binding constructors.
    /// Pass that borrow as the first argument to generated `BindingResources::initialize`.
    /// Resource preparation receives no initialization context.
    ///
    /// A constructor error fails deployment startup and prevents reaction execution.
    pub fn initialize_bindings<R, B, InitializeBindings>(
        self,
        initialize_bindings: InitializeBindings,
    ) -> BindingSetup<PrepareResources, InitializeBindings>
    where
        PrepareResources: FnOnce(ExecutionEpoch) -> Result<R, ExecutionError>,
        InitializeBindings: FnOnce(FactoryContext<'_>, R) -> Result<B, ExecutionError>,
    {
        BindingSetup {
            prepare_resources: self.prepare_resources,
            initialize_bindings,
        }
    }
}
