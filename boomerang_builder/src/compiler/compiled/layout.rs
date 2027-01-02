//! Resolve authored argument slots once for both live and generated execution.
use super::{CallbackLayout, CompiledParameter, OwnedEnclaveImage};
use crate::{
    authoring::Access,
    compiler::{ArgumentBinding, CompileError},
};
use std::collections::BTreeMap;
use tinymap::TinyMapRef;

impl OwnedEnclaveImage {
    /// Assign state positions in the same path order used for live factory construction.
    pub(crate) fn resolve_layouts(&mut self) -> Result<(), CompileError> {
        if self.declarations.is_empty() {
            return Ok(());
        }
        let instances = self
            .declarations
            .keys()
            .enumerate()
            .map(|(i, id)| (id, i))
            .collect::<BTreeMap<_, _>>();
        let positions = TinyMapRef::from_slice(&self.method_positions);
        let operands = TinyMapRef::from_slice(&self.callback_arguments);
        self.layouts = self
            .reactions()
            .iter()
            .map(|(id, row)| {
                let invalid = || CompileError::InvalidDeployment {
                    message: format!(
                        "invalid callback layout for reaction {id:?} in {}",
                        self.id()
                    ),
                };
                let component = self
                    .required_bindings
                    .get(row.binding())
                    .ok_or_else(invalid)?
                    .component();
                let Some((declaration, _)) = self.declarations.get(component) else {
                    return Ok(None);
                };
                let method = declaration
                    .reactions
                    .get(positions[id] as usize)
                    .ok_or_else(invalid)?;
                let bindings = method.bind_arguments(&operands[id]).map_err(|error| {
                    CompileError::InvalidDeployment {
                        message: format!("{component}.{}: {error}", method.name),
                    }
                })?;
                let reads = row
                    .use_ports()
                    .get(&self.reaction_use_ports)
                    .ok_or_else(invalid)?;
                let writes = row
                    .effect_ports()
                    .get(&self.reaction_effect_ports)
                    .ok_or_else(invalid)?;
                let mut parameters = Vec::with_capacity(bindings.len());
                let mut members = 0;
                for binding in bindings {
                    let parameter = parameter(binding);
                    let allowed = if parameter.role == Access::Write {
                        writes
                    } else {
                        reads
                    };
                    for port in parameter
                        .port
                        .iter()
                        .chain(parameter.members.iter().map(|m| &m.1))
                    {
                        if !allowed.contains(port) {
                            return Err(CompileError::InvalidDeployment {
                                message: format!(
                                    "undeclared {:?} of {} in {component}.{}",
                                    parameter.role, parameter.path, method.name
                                ),
                            });
                        }
                    }
                    members += parameter.members.len();
                    parameters.push(parameter);
                }
                Ok(Some(CallbackLayout {
                    instance: instances[component],
                    parameters: parameters.into(),
                    members,
                }))
            })
            .collect::<Result<_, CompileError>>()?;
        Ok(())
    }
}

/// Preserve logical paths for diagnostics and the physical destinations for dispatch.
fn parameter(binding: ArgumentBinding<'_>) -> CompiledParameter {
    use ArgumentBinding::*;
    let mut members = Box::default();
    let (role, path, port, timer, required) = match binding {
        ActionRead(path, action, required) => (Access::Read, path, None, Some(action), required),
        Schedule(path, action) => (Access::Schedule, path, None, Some(action), false),
        Presence(path, action) => (Access::Presence, path, None, Some(action), false),
        Read(path, port, required) => (Access::Read, path, Some(port), None, required),
        Write(path, port) => (Access::Write, path, Some(port), None, false),
        Bank {
            path,
            write,
            members: ports,
        } => {
            members = ports
                .into_iter()
                .map(|(name, port)| (name.into(), port))
                .collect();
            (
                if write { Access::Write } else { Access::Read },
                path,
                None,
                None,
                false,
            )
        }
        Transition(path, kind) => (Access::Transition(kind), path, None, None, false),
        Tag => (Access::Tag, "", None, None, false),
        Stop => (Access::Stop, "", None, None, false),
    };
    CompiledParameter {
        role,
        path: path.into(),
        port,
        timer,
        required,
        members,
    }
}
