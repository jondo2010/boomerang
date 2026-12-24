//! Deployment defaults for the hosted scheduler.

use crate::{CompilationError, DeploymentConfiguration};
use boomerang_builder::compiler::{
    ApplicationTopology, BoundaryBinding, BoundaryPolicies, CodecCapabilityId, CoordinationBackend,
    CoordinationSelection, DeploymentPlan, FederateConfig, FederateId, FlowId, InvalidStableId,
    PhysicalBoundaryMetadata, PlacementPlan, RuntimeBackendId, StableEnclaveId, TargetTriple,
    TransportCapabilityId,
};
use boomerang_runtime_types::image::{
    BoundaryFailurePolicy, CodecPolicy, RecoveryPolicy, SecurityPolicy, TimingPolicy,
    TransportPolicy,
};
use std::collections::BTreeSet;

/// Place whole Enclaves on hosted Federates with one target and fail-stop recovery.
///
/// Local routes share typed leases. Cross-Federate routes use the central RTI and the
/// `values` flow with bounded Postcard messages over reliable ordered TCP.
/// The transport provides best-effort timing and no encryption or authentication.
/// A boundary failure propagates a stop request.
///
/// Use [`DeploymentConfiguration`] for different targets, flows or policies.
pub struct HostedDeployment<'a> {
    /// Cargo target shared by the generated members.
    target: &'a TargetTriple,
    /// Local execution or distributed execution under the central RTI.
    coordination: CoordinationSelection,
    /// Fallback owner for Enclaves without an explicit placement.
    default: Option<&'a str>,
    /// Keep all selections so the builder can diagnose duplicate assignments.
    placements: Vec<(&'a str, &'a str)>,
}

impl<'a> HostedDeployment<'a> {
    /// Run all Enclaves on one Federate in the same process.
    pub fn local(host: &'a str, target: &'a TargetTriple) -> Self {
        Self {
            target,
            coordination: CoordinationSelection::Local,
            default: Some(host),
            placements: Vec::new(),
        }
    }

    /// Run two or more Federates under the central RTI.
    pub fn federated(target: &'a TargetTriple) -> Self {
        Self {
            target,
            coordination: CoordinationSelection::Distributed {
                backend: CoordinationBackend::CentralRti,
            },
            default: None,
            placements: Vec::new(),
        }
    }

    /// Select the owner of all Enclaves without an explicit assignment.
    pub fn default_federate(&mut self, federate: &'a str) {
        self.default = Some(federate);
    }

    /// Assign an Enclave by its stable topology name. Each Enclave accepts one explicit assignment.
    pub fn place(&mut self, enclave: &'a str, federate: &'a str) {
        self.placements.push((enclave, federate));
    }

    /// Expand placements and bind only the connections that cross process boundaries.
    pub fn resolve(
        self,
        app: &ApplicationTopology,
    ) -> Result<DeploymentConfiguration, CompilationError> {
        let name = label(&self.coordination);
        let assignments = self
            .placements
            .into_iter()
            .map(|(enclave, owner)| Ok((StableEnclaveId::new(enclave)?, FederateId::new(owner)?)))
            .collect::<Result<Vec<_>, InvalidStableId>>()?;
        let plan = app
            .place_enclaves(self.default.map(FederateId::new).transpose()?, assignments)
            .map_err(|error| CompilationError::resolve(error, name))?;
        configuration(&plan, Some(self.coordination), |_| self.target)
    }
}

/// Apply member-specific targets before the compiler constructs the image.
pub(crate) fn typed_configuration(
    plan: &DeploymentPlan,
    default: &TargetTriple,
) -> Result<DeploymentConfiguration, CompilationError> {
    configuration(plan.placement(), None, |id| {
        plan.target(id).unwrap_or(default)
    })
}

/// Diagnostic label for the coordination policy.
fn label(coordination: &CoordinationSelection) -> &'static str {
    match coordination {
        CoordinationSelection::Local => "local",
        CoordinationSelection::Distributed { .. } => "distributed",
    }
}

/// Use the same transport and recovery policies for both placement APIs.
fn configuration<'a>(
    plan: &PlacementPlan,
    coordination: Option<CoordinationSelection>,
    target: impl Fn(&FederateId) -> &'a TargetTriple,
) -> Result<DeploymentConfiguration, CompilationError> {
    let owners: BTreeSet<_> = plan.placements.iter().map(|p| p.federate()).collect();
    let coordination = coordination.unwrap_or(if owners.len() == 1 {
        CoordinationSelection::Local
    } else {
        CoordinationSelection::Distributed {
            backend: CoordinationBackend::CentralRti,
        }
    });
    let name = label(&coordination);
    coordination
        .validate_federate_count(owners.len())
        .map_err(|error| CompilationError::resolve(error, name))?;
    let runtime = RuntimeBackendId::new("next")?;
    let federates = owners
        .into_iter()
        .map(|owner| {
            FederateConfig::new(
                owner.clone(),
                target(owner).clone(),
                runtime.clone(),
                RecoveryPolicy::FailStop,
            )
        })
        .collect();
    let boundaries = plan
        .boundaries
        .iter()
        .cloned()
        .map(|id| {
            Ok(BoundaryBinding::new(
                id,
                FlowId::new("values")?,
                PhysicalBoundaryMetadata::new(None, None),
                CodecCapabilityId::new("postcard")?,
                TransportCapabilityId::new("tcp")?,
                BoundaryPolicies::new(
                    BoundaryFailurePolicy::PropagateStop,
                    TransportPolicy::ReliableOrderedFramed,
                    CodecPolicy::CanonicalBounded,
                    TimingPolicy::BestEffort,
                    SecurityPolicy::None,
                ),
            ))
        })
        .collect::<Result<_, InvalidStableId>>()?;
    Ok(DeploymentConfiguration {
        name: name.into(),
        placements: plan.placements.clone(),
        federates,
        coordination,
        boundaries,
    })
}
