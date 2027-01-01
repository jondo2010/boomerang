//! Lower a local deployment for live execution or a generated runner.

use crate::compiler::{local, CompileError, DeploymentResolution, OwnedEnclaveImage};
use boomerang_runtime_types::image::PortIndex;

/// The image, schedule and local delays for one enclave.
///
/// The host retains this program for live execution. The code generator reads the
/// same tables to emit a runner. Neither operation requires a transport.
pub struct LocalProgram {
    /// Runtime tables for the compiled enclave.
    image: OwnedEnclaveImage,
    /// Delayed links with source, destination and delay in nanoseconds.
    delays: Vec<(PortIndex, PortIndex, u64)>,
    /// Local schedule for the same enclave.
    local: local::OwnedLocalSchedule,
    /// Number of payload slots for execution.
    payload_slots: u32,
}
impl LocalProgram {
    /// Lower one enclave without constructing reactor state. The options select the execution width.
    pub fn compile(
        resolved: DeploymentResolution<'_>,
        options: &local::PortableOptions,
    ) -> Result<Self, CompileError> {
        Self::compile_with_ports(resolved, options, None)
    }

    /// Return the compiler-assigned endpoint indices when a local observer needs them.
    /// Read the map only after successful compilation of a single Enclave.
    pub fn compile_with_ports(
        resolved: DeploymentResolution<'_>,
        options: &local::PortableOptions,
        ports: Option<&mut std::collections::BTreeMap<crate::compiler::PortId, PortIndex>>,
    ) -> Result<Self, CompileError> {
        Self::compile_with_providers(resolved, options, ports, None)
    }

    /// Add same-tag provider prerequisites before conflict ordering and resolve dispatch keys.
    pub fn compile_with_providers(
        resolved: DeploymentResolution<'_>,
        options: &local::PortableOptions,
        ports: Option<&mut super::LocalPorts>,
        providers: Option<&mut crate::compiler::deferred::RecordedProviders>,
    ) -> Result<Self, CompileError> {
        let (deployment, mut schedules) =
            super::lower_portable(ports, providers, &resolved, options)?;
        let invalid = || CompileError::InvalidDeployment {
            message:
                "expected one local enclave with complete reactor declarations and local routes"
                    .into(),
        };
        if schedules.len() != 1 {
            return Err(invalid());
        }
        let mut local = schedules.remove(0);
        let mut image = deployment.into_single_enclave().ok_or_else(invalid)?;
        if (!options.infer_parallel_lanes && local.capacities.active_invocations != 1)
            || image.declarations.len() != image.reactors().len()
        {
            return Err(invalid());
        }
        // Placement sorted endpoints by stable boundary and direction. Only a
        // complete logical pair can become an event without a transport owner.
        use boomerang_runtime_types::image::{RouteDirection, TimingDomain};
        let mut delays = Vec::new();
        for pair in image.routes().as_slice().chunks(2) {
            let [a, b] = pair else { return Err(invalid()) };
            let (out, input) = if a.direction() == RouteDirection::Outbound {
                (a, b)
            } else {
                (b, a)
            };
            if out.direction() != RouteDirection::Outbound
                || input.direction() != RouteDirection::Inbound
                || out.boundary_identity() != input.boundary_identity()
                || out.timing_domain() != TimingDomain::Logical
                || input.timing_domain() != TimingDomain::Logical
                || out.delay_nanos() == 0
                || out.delay_nanos() != input.delay_nanos()
            {
                return Err(invalid());
            }
            delays.push((out.local_port(), input.local_port(), out.delay_nanos()));
        }
        image.routes = tinymap::HeapTinyMapBuilder::heap().seal();
        local.routes = Default::default();
        Ok(Self {
            image,
            delays,
            local,
            payload_slots: options.payload_slots,
        })
    }
    /// Return stable mode identities in image order for a single local enclave.
    pub fn mode_ids(
        topology: &crate::compiler::ApplicationTopology,
    ) -> Vec<&crate::compiler::ModeId> {
        let mut reactors = topology.reactors().collect::<Vec<_>>();
        super::sort_by_encoded_identity(&mut reactors);
        super::enclave::ordered_modes(topology, &reactors)
            .into_iter()
            .map(|(id, _)| id)
            .collect()
    }

    /// Access the closed image and its bound schedule.
    pub fn parts(&self) -> (&OwnedEnclaveImage, &local::OwnedLocalSchedule) {
        (&self.image, &self.local)
    }
    /// Source port, destination port and positive logical delay in nanoseconds.
    pub fn delays(&self) -> &[(PortIndex, PortIndex, u64)] {
        &self.delays
    }
    /// The compiler-selected payload capacity.
    pub fn payload_slots(&self) -> u32 {
        self.payload_slots
    }
}
