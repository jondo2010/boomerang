//! Keep Rust source paths separate from the stable identities in the compiler model.

use crate::compiler::{
    deferred::RecordedProviders, local::PortableOptions, ApplicationTopology, CompileError,
    ComponentInstanceId, DeploymentResolution, ImplementationBinding, ImplementationCatalog,
    InvalidStableId, LocalObservations, LocalProgram, PrecedenceCause, ResolveError, TargetTriple,
};
use std::collections::BTreeMap;

/// A validated topology and its selected implementations before placement.
///
/// Several instances can select the same implementation. Each instance retains
/// its own configuration and target binding.
pub struct AuthoredApplication {
    /// Logical components, resources, and connections.
    pub topology: ApplicationTopology,
    /// Descriptors indexed by implementation identity.
    pub catalog: ImplementationCatalog,
    /// Implementation selected for each component instance.
    pub selections: Vec<ImplementationBinding>,
    /// Rust source information for each instance that supplies a target initializer.
    pub bindings: BTreeMap<ComponentInstanceId, TargetBinding>,
}

/// Rust names and configuration that a generator needs to initialize one target instance.
pub struct TargetBinding {
    /// Facade import selected by the reactor attribute.
    pub facade: &'static str,
    /// Rust module that declares the initializer.
    pub module: &'static str,
    /// Name of the implementation state type in that module.
    pub state: &'static str,
    /// How the target obtains this instance's configuration.
    pub config: RootConfig,
}

/// Source of the configuration for a generated reactor instance.
pub enum RootConfig {
    /// Obtain the child configuration from the enclosing reactor.
    Child,
    /// Emit a Rust expression for a value such as `()`, a Boolean, or an integer.
    Literal(String),
    /// Call the configuration factory at the supplied Rust path.
    Factory(&'static str),
    /// The generator cannot reproduce this root value. Supply a configuration factory.
    Unsupported,
}

/// Failure to select or lower one local application.
#[derive(Debug, thiserror::Error)]
pub enum LocalCompilationError {
    /// Invalid host target.
    #[error(transparent)]
    Target(#[from] InvalidStableId),
    /// Incompatible topology or implementation selection.
    #[error(transparent)]
    Resolve(#[from] ResolveError),
    /// Invalid local schedule.
    #[error(transparent)]
    Lower(#[from] CompileError),
    /// A recorded provider depends on its own result through an immediate path.
    #[error("immediate feedback cycle through {0}")]
    Feedback(String, #[source] CompileError),
}

/// Structural requirements for reusing a compiled local program.
pub struct ScheduleRequirements {
    /// Stable structure and the identity of the original draft.
    topology: ApplicationTopology,
    /// Selected implementation for each authored component.
    selections: Vec<ImplementationBinding>,
}

impl ScheduleRequirements {
    /// The original topology preserves the identity of its handles.
    pub fn topology(&self) -> &ApplicationTopology {
        &self.topology
    }

    /// A fresh graph can supply new configuration values for the same selected components.
    pub fn accepts(&self, candidate: &Self) -> bool {
        self.topology == candidate.topology && self.selections == candidate.selections
    }
}

impl AuthoredApplication {
    /// Retain only the structure required to validate subsequent configurations.
    pub fn into_requirements(self) -> ScheduleRequirements {
        ScheduleRequirements {
            topology: self.topology,
            selections: self.selections,
        }
    }

    /// Compile for the current host with automatic parallel lane selection.
    pub fn compile_host(
        &self,
        observations: Option<&mut LocalObservations>,
        providers: Option<&mut RecordedProviders>,
    ) -> Result<LocalProgram, LocalCompilationError> {
        let target = TargetTriple::new(format!(
            "{}-unknown-{}",
            std::env::consts::ARCH,
            std::env::consts::OS
        ))?;
        self.compile_local(
            target,
            &PortableOptions {
                infer_parallel_lanes: true,
                ..Default::default()
            },
            observations,
            providers,
        )
    }

    /// Resolve the selected implementations once before lowering the local schedule.
    pub fn compile_local(
        &self,
        target: TargetTriple,
        options: &PortableOptions,
        observations: Option<&mut LocalObservations>,
        mut providers: Option<&mut RecordedProviders>,
    ) -> Result<LocalProgram, LocalCompilationError> {
        let resolved = DeploymentResolution::local_borrowed(
            &self.topology,
            &self.catalog,
            &self.selections,
            target,
        )?;
        let result =
            LocalProgram::observed(resolved, options, observations, providers.as_deref_mut());
        result.map_err(|error| {
            if let (CompileError::ReactionCycle { dependencies, .. }, Some(providers)) =
                (&error, providers)
            {
                let paths = dependencies
                    .iter()
                    .filter_map(|edge| {
                        let PrecedenceCause::Port(port) = &edge.cause else {
                            return None;
                        };
                        let source = providers.sources.iter().find(|source| {
                            source.reaction == edge.after && source.prerequisites.contains(port)
                        })?;
                        Some(format!("{port} -> {}", source.delivery))
                    })
                    .collect::<std::collections::BTreeSet<_>>();
                if !paths.is_empty() {
                    return LocalCompilationError::Feedback(
                        paths.into_iter().collect::<Vec<_>>().join(", "),
                        error,
                    );
                }
            }
            error.into()
        })
    }
}
