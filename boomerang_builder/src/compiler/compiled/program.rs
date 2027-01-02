//! Lower a local deployment for live execution or a generated runner.

use crate::authoring::ChildKey;
use crate::compiler::{
    local, lower, CompileError, ComponentInstanceId, DeploymentResolution, ModeId,
    OwnedEnclaveImage, PortId, ReactorField,
};
use boomerang_runtime_types::image::{ActionIndex, BindingSlotIndex, ModeIndex, PortIndex};
use std::collections::{BTreeMap, BTreeSet};
use tinymap::TinyMap;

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
    /// Component and exported Rust symbol in dense binding order.
    symbols: TinyMap<BindingSlotIndex, (ComponentInstanceId, String)>,
    /// Input sender destinations by instance and local resource path.
    destinations: BTreeMap<(ComponentInstanceId, String), ActionIndex>,
    /// Stable child identities in each parent declaration’s child order.
    children: BTreeMap<ComponentInstanceId, TinyMap<ChildKey, ComponentInstanceId>>,
    /// Physical actions need a native execution clock.
    physical: bool,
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
        ports: Option<&mut LocalPorts>,
        providers: Option<&mut crate::compiler::deferred::RecordedProviders>,
    ) -> Result<Self, CompileError> {
        let mut observations = LocalObservations::default();
        let program = Self::observed(
            resolved,
            options,
            ports.as_ref().map(|_| &mut observations),
            providers,
        )?;
        if let Some(ports) = ports {
            *ports = observations.ports;
        }
        Ok(program)
    }

    /// Lower a local schedule and capture optional bindings in compiler order.
    pub(crate) fn observed(
        resolved: DeploymentResolution<'_>,
        options: &local::PortableOptions,
        observations: Option<&mut LocalObservations>,
        providers: Option<&mut crate::compiler::deferred::RecordedProviders>,
    ) -> Result<Self, CompileError> {
        let (deployment, mut schedules) =
            lower::lower_portable(observations, providers, &resolved, options)?;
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
        let mut symbols = TinyMap::<BindingSlotIndex, _>::new();
        for binding in image.required_bindings().iter() {
            symbols.insert((binding.component().clone(), binding.symbol()));
        }
        let mut physical = false;
        let mut children = BTreeMap::<_, TinyMap<ChildKey, _>>::new();
        for (id, declaration, _) in image.reactor_declarations() {
            for field in &declaration.fields {
                match field {
                    ReactorField::Physical(..) => physical = true,
                    ReactorField::Child(name) | ReactorField::ScopedChild(name, _) => {
                        let path = declaration.field_path(id.path(), name).map_err(|error| {
                            CompileError::InvalidDeployment {
                                message: error.to_string(),
                            }
                        })?;
                        children
                            .entry(id.clone())
                            .or_default()
                            .insert(ComponentInstanceId::from_path(path));
                    }
                    _ => {}
                }
            }
        }
        let mut destinations = BTreeMap::new();
        for (id, row) in image.reactions().iter() {
            let callback = image.authored_callback(id).ok_or_else(invalid)?;
            let (name, _) = &symbols[row.binding()];
            for parameter in &callback.layout.parameters {
                if let (crate::authoring::Access::Read, Some(action)) =
                    (parameter.role, parameter.timer)
                {
                    destinations.insert((name.clone(), parameter.path.to_string()), action);
                }
            }
        }
        Ok(Self {
            symbols,
            destinations,
            physical,
            children,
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
        lower::local_mode_ids(topology)
    }

    /// Component paths and symbols in runtime binding slot order.
    pub fn binding_symbols(&self) -> &TinyMap<BindingSlotIndex, (ComponentInstanceId, String)> {
        &self.symbols
    }

    /// Resolve an input sender to an action with a value binding.
    pub fn input_action(&self, path: &(ComponentInstanceId, String)) -> Option<ActionIndex> {
        self.destinations.get(path).copied()
    }

    /// Resolve a child key from the matching parent declaration to its stable identity.
    pub fn child_id(
        &self,
        parent: &ComponentInstanceId,
        child: ChildKey,
    ) -> Option<&ComponentInstanceId> {
        self.children.get(parent)?.get(child)
    }

    /// Whether the program declares physical actions.
    pub fn has_physical_actions(&self) -> bool {
        self.physical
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

/// Physical and virtual observation slots by stable endpoint.
type LocalPorts = BTreeMap<PortId, PortIndex>;

/// Stable names and observation slots keyed by compiled mode.
type ModeSlots = BTreeMap<ModeIndex, (PortIndex, String)>;

/// Optional observation metadata for a single local image.
#[derive(Default)]
pub struct LocalObservations {
    /// Group paths requested before lowering.
    pub groups: BTreeSet<PortId>,
    /// Physical storage aliases and observation-only slots for mode groups.
    pub ports: LocalPorts,
    /// Effective mode names and their observation slots.
    pub modes: ModeSlots,
}

impl LocalObservations {
    /// Assign virtual slots after the last runtime port, using the exact image order.
    pub(in crate::compiler) fn bind_modes<'a>(
        &mut self,
        image: &OwnedEnclaveImage,
        ids: impl Iterator<Item = &'a ModeId> + Clone,
    ) -> Result<(), CompileError> {
        self.modes.clear();
        let invalid = |message| CompileError::InvalidDeployment { message };
        for (offset, group) in self.groups.iter().enumerate() {
            let (owner, _, _) = image
                .reactor_declarations()
                .find(|(owner, decl, _)| {
                    decl.fields.iter().any(|field| {
                        let ReactorField::Modes(name, _) = field else {
                            return false;
                        };
                        owner
                            .path()
                            .append_name(name.as_str())
                            .map(PortId::from_path)
                            .is_ok_and(|id| id == *group)
                    })
                })
                .ok_or_else(|| invalid(format!("missing mode group {group}")))?;
            let slot = PortIndex::new(
                (image.ports().len() + offset)
                    .try_into()
                    .map_err(|_| invalid("mode observation index overflow".into()))?,
            );
            if self.ports.insert(group.clone(), slot).is_some() {
                return Err(invalid(format!("ambiguous mode group {group}")));
            }
            for (i, id) in ids.clone().enumerate() {
                if id
                    .path()
                    .segments()
                    .split_last()
                    .is_some_and(|(_, parent)| parent == owner.path().segments())
                {
                    let name = id.to_string().rsplit('/').next().unwrap().to_owned();
                    self.modes.insert(
                        ModeIndex::new(
                            i.try_into()
                                .map_err(|_| invalid("mode index overflow".into()))?,
                        ),
                        (slot, name),
                    );
                }
            }
        }
        Ok(())
    }
}
