//! Keep Rust source paths separate from the stable identities in the compiler model.

use crate::compiler::{
    ApplicationTopology, ComponentInstanceId, ImplementationBinding, ImplementationCatalog,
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
