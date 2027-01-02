//! Validate an application topology and compile its deployment into scheduler tables.
//!
//! # From declarations to execution
//!
//! 1. Resolve each [`ReactorDeclaration`] into a [`ConfiguredComponent`].
//!    Several instances can share a component descriptor.
//! 2. Use [`PlacementBuilder`] to assign instances in an [`ApplicationTopology`]
//!    to Enclaves and Federates.
//! 3. Resolve the implementation selections, placements, and boundary policies.
//!    [`DeploymentResolution`] can borrow application data. [`ResolvedDeployment`] owns it.
//! 4. Choose a compilation method. Both methods consume the resolution.
//!
//! [`DeploymentResolution::lower`] produces an [`OwnedCompiledDeployment`].
//! [`DeploymentResolution::lower_portable`] also applies reaction policies and produces
//! a [`local::OwnedLocalSchedule`] for each Enclave in image order.
//!
//! # Stable identities and runtime indices
//!
//! Use stable identities for configuration and diagnostics. For example, a bank index
//! and a field name form separate segments in a [`StablePath`].
//!
//! ```
//! use boomerang_builder::compiler::{ComponentInstanceId, ReactorDeclaration};
//!
//! let sensor = ReactorDeclaration::instance_id("plant/sensors[2]")?;
//! assert_eq!(sensor.to_string(), "plant/sensors/#b2");
//! assert_eq!(ComponentInstanceId::new(sensor.to_string())?, sensor);
//! # Ok::<(), boomerang_builder::compiler::InvalidStableId>(())
//! ```
//!
//! Compilation assigns dense indices for the tables in each image.
//! Use each index only with its own image. The host owns the table storage
//! and lends views that implement the [`boomerang_runtime_types::image`] schema.
//!
//! `boomerang_codegen` supplies the target Rust paths and emits the application source.
//! Its `cargo-build` feature tracks Cargo inputs and publishes the generated files.

mod authoring;
mod compiled;
mod coordination;
mod debug;
/// Explicit deployment selections supplied to the compiler.
mod deployment;
mod diagram;
pub use diagram::{LiniDiagram, LiniLayout};
mod placement_builder;
pub use placement_builder::{
    Destination, EnclaveHandle, FederateHandle, Placement, PlacementBuilder,
};
pub mod deferred;
mod dependencies;
pub use dependencies::{connection_delay, RootRelation};
/// Backend-neutral federation graph analysis.
pub mod federation;
use boomerang_identity as identity;
/// Signed duration used by compiler timing declarations.
pub use time::Duration as SignedDuration;
/// Scheduling policies, resource limits, and activation tables for one Enclave.
pub mod local;
mod lower;
mod model;
mod packed;
/// Canonical implementation and placement resolution.
mod resolved;

/// Reserve a process-local owner. No application data crosses this counter.
fn try_new_owner() -> Result<std::num::NonZeroU64, TopologyBuildError> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = NEXT
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        .map_err(|_| TopologyBuildError::IdentityExhausted)?;
    Ok(std::num::NonZeroU64::new(id).expect("owner identities start at one"))
}

/// Infallible constructors must stop before an exhausted counter can reuse an identity.
pub(crate) fn new_owner() -> std::num::NonZeroU64 {
    try_new_owner().expect("builder owner identities exhausted")
}

pub use authoring::{
    ArgumentBinding, ComponentPorts, ComponentTree, ComponentTreeBuilder, ComponentWiring,
    ConfiguredComponent, DeclarationError, Instance, InstanceDirectory, InstanceView,
    PayloadSchema, PendingLink, PortView, ReactionArgument, ReactionDeclaration, ReactionTrigger,
    ReactorDeclaration, ReactorField, TopologyAuthoringError, TopologyDraft, TopologyIdentity,
    TopologyInput, TopologyOutput, TreeNode,
};
pub use compiled::{
    direct_binding_symbol, AuthoredCallback, BoundaryEndpointContract, CallbackArgument,
    CallbackLayout, CompiledDeploymentValidationError, CompiledParameter, FederateSlice,
    GlobalFederationImage, LocalObservations, LocalProgram, OwnedCompiledDeployment,
    OwnedEnclaveImage, OwnedFederateImage, OwnedRouteImage, RequiredBinding, RequiredBindings,
    ResolvedInitializerAction, ResolvedInitializerCapabilities,
};
pub use coordination::{CoordinationProjectionError, OwnedCoordinationProjection, OwnedRtiImage};
pub use deployment::{
    BoundaryBinding, BoundaryPolicies, CoordinationBackend, CoordinationSelection, FederateConfig,
    ImplementationBinding, ImplementationCatalog, PhysicalBoundaryMetadata, PlacementAssignment,
};
pub use identity::{
    ActionId, ApplicationId, BindingSlotId, BoundaryId, CodecCapabilityId, ComponentInstanceId,
    ContractId, FederateId, FlowId, ImplementationId, InvalidStableId, ModeId, ObservationPoint,
    PhysicalBoundaryId, PlacementGroupId, PortId, ReactionId, ReactorId, RuntimeBackendId,
    StableEnclaveId, StablePath, StablePathSegment, StableText, TargetTriple,
    TransportCapabilityId,
};
pub use lower::{CompileError, PrecedenceCause, ReactionPrecedence};
pub use model::ApplicationTopologyBuilder;
pub use model::{
    Action, ActionKind, ApplicationTopology, BankMember, ComponentInstance, Connection,
    ConnectionSemantics, Enclave, InvalidBankMember, Mode, ModeTransition, ModeTransitionKind,
    PlacementGroup, Port, PortDirection, Reaction, ReactionOptions, ReactionRelation,
    ReactionRelationFlags, ReactionRelationTarget, Reactor, ReactorPlacement, TopologyBuildError,
};
pub use resolved::{
    DeploymentResolution, ImplementationBindings, PlacementPlan, ResolveError, ResolvedDeployment,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topology_builder_rejects_duplicate_component_ids() {
        let mut builder = ApplicationTopologyBuilder::new("vehicle").unwrap();
        builder
            .add_component(ComponentInstance::new("vehicle/sensor", "sensor.v1", 1).unwrap())
            .unwrap();
        let error = builder
            .add_component(ComponentInstance::new("vehicle/sensor", "sensor.v2", 1).unwrap())
            .unwrap_err();
        assert!(
            matches!(error, TopologyBuildError::DuplicateIdentity { kind: "component", id } if id == "vehicle/sensor")
        );
        let topology = builder.finish().unwrap();
        let sensor = ComponentInstanceId::new("vehicle/sensor").unwrap();
        assert_eq!(
            topology.component(&sensor).unwrap().contract().as_str(),
            "sensor.v1"
        );
    }

    #[test]
    fn topology_debug_uses_stable_identity_not_dense_keys() {
        let mut builder = ApplicationTopologyBuilder::new("vehicle").unwrap();
        builder
            .add_component(ComponentInstance::new("vehicle/sensor", "sensor", 3).unwrap())
            .unwrap();
        let debug = format!("{:?}", builder.finish().unwrap());
        assert!(debug.contains("vehicle/sensor"));
        assert!(debug.contains("contract: \"sensor\""), "{debug}");
        assert!(debug.contains("contract_version: 3"), "{debug}");
        assert!(!debug.contains("ComponentKey"));
    }
}
