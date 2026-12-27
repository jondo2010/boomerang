//! Destination exports for native producers and factory-time peer route binding.
//!
//! Runner registration creates one [`WorkerInputs`] for each selected destination Enclave.
//! Aggregate registration hides those Enclave handles behind generated methods named by authored component and action paths.
//! The destination worker prepares its native inbox, canonical gate, and signal before factory construction.
//! Every worker completes that preparation before any authored state factory executes.
//!
//! A factory passes [`FactoryContext`] to generated `bind_routes` to attach compiler-selected peer destinations.
//! The shared `RouteResolver` implementation checks each peer's image and endpoint type in this deployment's startup registry.
//! Low-level assembly can also acquire a destination through [`FactoryContext::bind`] with an explicit same-deployment handle.
//! External producers acquire an [`InputSender`] through [`WorkerInputs::get`] after successful startup release.
//! Generated aggregate exports use [`InputEndpoint`] to acquire and cache that sender on their first accepted submission.
//! Each handle retains a capture clock on the same timeline as its assigned worker.
//! That sender reserves canonical capacity before capture, then queues values for validation on the destination worker.
//! Factory-bound peer routes continue to publish directly through the canonical gate.
//! Startup release remains complete after later failure; admission and failure signals then decide whether input can proceed.
//!
//! Handles retain shared owners. Cloning them does not copy application state or payloads.
//! This module exposes destinations; the shared runtime retains input admission and route publication algorithms.

use super::{control::Control, destinations::Destinations};
use crate::{HostedSignal, InputSender, NativeClock};
use boomerang_runtime::{
    error::{AdmissionError, ExecutionError},
    execution::{
        application::InitializationContext,
        ingress::IngressGate,
        input::{InputEndpoint, InputError, InputRejection},
    },
    time::ExecutionEpoch,
};
use boomerang_runtime_types::image::{ActionIndex, EnclaveId};
use std::sync::{Arc, OnceLock};

/// Prepared input access for one destination Enclave in this deployment.
///
/// [`crate::DeploymentRunner`] returns this handle when application wiring registers an Enclave.
/// Its parameter `G` is `SharedGate<D::Gate>` for the registered definition `D`.
/// Public lookups return `None` until all workers complete successful startup.
/// [`Self::get`] releases a native inbox sender; factories use [`FactoryContext::bind`] for direct peer route access.
/// Generated aggregate exports use its [`InputEndpoint`] implementation without exposing Enclave identities to application startup.
///
/// Cloning retains the same gate, signal, and deployment control owners.
/// Startup release remains complete after a later failure.
/// After release, admission operations and the retained failure signal determine whether a producer can submit input.
pub struct WorkerInputs<G: IngressGate, C = NativeClock> {
    /// Immutable endpoint installed once during worker preflight; factories also borrow its canonical destination.
    pub(super) prepared: Arc<OnceLock<InputSender<G>>>,
    /// Deployment authority used to check successful startup release and factory membership.
    pub(super) control: Arc<Control>,
    /// Capture clock with the same origin as this worker's execution clock.
    pub(super) clock: C,
    /// Producer endpoint acquired once after startup for generated external input submission.
    pub(super) sender: Option<InputSender<G>>,
}
impl<G: IngressGate, C: Clone> Clone for WorkerInputs<G, C> {
    fn clone(&self) -> Self {
        Self {
            prepared: self.prepared.clone(),
            control: self.control.clone(),
            clock: self.clock.clone(),
            sender: None,
        }
    }
}

impl<G: IngressGate + Clone, C: boomerang_runtime::execution::timing::Clock> InputEndpoint
    for WorkerInputs<G, C>
{
    type Value = G::Value;

    fn is_ready(&self) -> bool {
        self.control.start_allowed()
    }

    fn submit(
        &mut self,
        action: ActionIndex,
        value: Self::Value,
    ) -> Result<(), InputRejection<Self::Value>> {
        if self.sender.is_none() {
            self.sender = self.get();
        }
        let Some(sender) = &mut self.sender else {
            return Err(InputRejection {
                cause: InputError::Admission(AdmissionError::Closed),
                value,
            });
        };
        sender.submit(action, &mut self.clock, value)
    }
}
impl<G: IngressGate + Clone, C> WorkerInputs<G, C> {
    /// Clones the native inbox sender after successful startup, or returns `None` before release.
    ///
    /// Cache this endpoint for repeated submission; lookup reads the permanent startup publication.
    /// The clone shares canonical reservations and the bounded channel without copying payloads or application state.
    /// Successful publication means queue acceptance. The destination worker performs tag validation later.
    pub fn get(&self) -> Option<InputSender<G>> {
        if !self.control.start_allowed() {
            return None;
        }
        self.prepared.get().cloned()
    }
    /// Clones the destination's wake and failure signal after startup, or returns `None` before release.
    ///
    /// Observers use this handle to inspect retained failure or wake evidence.
    /// [`InputSender`] retains its own signal, so native submission needs no separate signal argument.
    pub fn signal(&self) -> Option<HostedSignal> {
        if !self.control.start_allowed() {
            return None;
        }
        self.prepared
            .get()
            .map(|input| input.destination().1.clone())
    }
}
/// Factory-scoped access to prepared peer destinations and validated execution identity.
///
/// The adapter supplies this value to a binding initializer on its assigned worker.
/// [`crate::BindingSetup::initialize_bindings`] registers that initializer for a prepared Enclave.
/// All Enclaves complete preflight preparation before the factory receives this context.
/// That preparation permits internal route binding before external input exports become available.
/// Generated `bind_routes(&context)` resolves compiled peer definitions through the shared `RouteResolver` trait.
/// Application code supplies no destination handles or route indices for that operation.
/// [`Self::initialization`] borrows permission for generated state initialization during this factory call.
/// The context supplies no application stepping or stop methods.
pub struct FactoryContext<'a> {
    /// Deployment owner used to reject input handles from another construction.
    pub(super) control: Arc<Control>,
    /// Enclave whose authored state this factory constructs.
    pub(super) enclave: EnclaveId<'static>,
    /// Shared runtime permission borrowed only for this worker's validated binding initialization.
    pub(super) initialization: &'a InitializationContext,
    /// Immutable startup registry used by generated composition to select prepared peer destinations.
    pub(super) destinations: &'a Destinations,
}
impl FactoryContext<'_> {
    /// Returns the validated execution epoch.
    pub fn epoch(&self) -> ExecutionEpoch {
        self.initialization.epoch()
    }
    /// Borrows permission to invoke generated state factories after the deployment resource barrier.
    ///
    /// Pass this context to generated `BindingResources::initialize` or `ApplicationBindings::new`.
    /// The borrow cannot outlive the current binding initialization callback.
    pub fn initialization(&self) -> &InitializationContext {
        self.initialization
    }
    /// Clones the prepared destination gate and signal from `inputs` during factory construction.
    ///
    /// Low-level assembly uses this explicit handle API; generated applications call `bindings.bind_routes(self)` instead.
    /// The handle must come from this same deployment runner.
    /// This setup access precedes the public startup-release checks on [`WorkerInputs::get`] and [`WorkerInputs::signal`].
    ///
    /// # Errors
    ///
    /// Returns `StaleIdentity` for another deployment's handle.
    /// Returns `Invocation` if destination preparation has not populated the gate or signal.
    pub fn bind<G: IngressGate + Clone>(
        &self,
        inputs: &WorkerInputs<G, impl Sized>,
    ) -> Result<(G, HostedSignal), ExecutionError> {
        if !Arc::ptr_eq(&self.control, &inputs.control) {
            return Err(ExecutionError::StaleIdentity);
        }
        let (gate, signal) = inputs
            .prepared
            .get()
            .ok_or(ExecutionError::Invocation)?
            .destination();
        Ok((gate.clone(), signal.clone()))
    }
    /// Returns this factory's typed Enclave identity.
    pub fn enclave(&self) -> EnclaveId<'static> {
        self.enclave
    }
}
