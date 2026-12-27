//! Prepared worker destinations for compiler-generated local route attachment.
//!
//! Runner registration records each Enclave's schedule and existing input publication cell.
//! Before worker launch, the runner shares the completed registry without a mutation lock.
//! Every worker populates its own cell before the resource barrier releases binding initialization.
//!
//! Generated `bind_routes` methods select peer definitions from the compiled topology.
//! [`FactoryContext`] resolves those definitions through this registry after the resource barrier.
//! Lookup checks both the selected image and the concrete endpoint type before it clones the gate and signal.
//! Type erasure applies only to this heterogeneous startup registry.
//! Generated publishers retain concrete handles and perform no registry lookup during execution.
//! Workers release the registry after binding initialization.

use super::{input::FactoryContext, WorkerInputs};
use crate::{HostedSignal, InputSender, SharedGate};
use boomerang_runtime::{
    error::ExecutionError,
    execution::{
        application::ApplicationDefinition, deployment::RouteResolver, ingress::IngressGate,
    },
};
use boomerang_runtime_types::image::{EnclaveId, LocalScheduleView};
use std::{
    any::Any,
    collections::BTreeMap,
    sync::{Arc, OnceLock},
};

/// One registered image and its existing worker-owned input publication cell.
struct Destination {
    /// Immutable schedule used to reject a foreign definition with the same Enclave identity.
    image: LocalScheduleView<'static>,
    /// Typed once-cell erased for storage alongside other Enclaves' different ingress value types.
    prepared: Arc<dyn Any + Send + Sync>,
}

/// Startup-only registry populated during registration and shared immutably before worker launch.
#[derive(Default)]
pub(super) struct Destinations {
    /// Entries keyed by stable identity, each retaining its original concrete endpoint type.
    entries: BTreeMap<EnclaveId<'static>, Destination>,
}

impl Destinations {
    /// Retains the already allocated publication cell for definition `D` during runner registration.
    pub fn insert<D>(&mut self, inputs: &WorkerInputs<SharedGate<D::Gate>, impl Sized>)
    where
        D: ApplicationDefinition,
        D::Gate: IngressGate + Send + 'static,
        <D::Gate as IngressGate>::Value: Send + 'static,
    {
        let image = D::schedule();
        self.entries.insert(
            image.enclave().enclave_id(),
            Destination {
                image,
                prepared: inputs.prepared.clone(),
            },
        );
    }
}

impl<D> RouteResolver<D> for FactoryContext<'_>
where
    D: ApplicationDefinition,
    D::Gate: IngressGate + Send + 'static,
    <D::Gate as IngressGate>::Value: Send + 'static,
{
    type Gate = SharedGate<D::Gate>;
    type Signal = HostedSignal;

    fn resolve(&self) -> Result<(Self::Gate, Self::Signal), ExecutionError> {
        let image = D::schedule();
        let destination = self
            .destinations
            .entries
            .get(&image.enclave().enclave_id())
            .filter(|destination| destination.image.enclave().same_backing(image.enclave()))
            .ok_or(ExecutionError::StaleIdentity)?;
        let prepared = destination
            .prepared
            .downcast_ref::<OnceLock<InputSender<SharedGate<D::Gate>>>>()
            .ok_or(ExecutionError::StaleIdentity)?;
        let (gate, signal) = prepared
            .get()
            .ok_or(ExecutionError::Invocation)?
            .destination();
        Ok((gate.clone(), signal.clone()))
    }
}
