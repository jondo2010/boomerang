//! Bind a shared Rust declaration tree to a single generated Enclave.
use super::{RunnerConstructor, RunnerTarget};
use anyhow::{bail, Context, Result};
use boomerang_builder::{
    authoring::{AuthoredApplication, RootConfig},
    compiler::{LocalProgram, ResolvedDeployment, TargetTriple},
};
use std::collections::BTreeMap;

/// Resolve a state imported from the same relative module in both crates.
pub(crate) fn state_path(root: &str, module: &str, state: &str) -> String {
    let root = module
        .split_once("::")
        .map_or_else(|| root.to_owned(), |(_, path)| format!("{root}::{path}"));
    format!("{root}::{state}")
}

/// Render a shared topology with identical module paths in the build script and target.
pub fn authored_schedule(
    application: impl Into<AuthoredApplication>,
    target: &str,
) -> Result<String> {
    let AuthoredApplication {
        topology,
        catalog,
        selections,
        mut bindings,
    } = application.into();
    let deployment =
        ResolvedDeployment::local(&topology, catalog, selections, TargetTriple::new(target)?)?;
    let program = LocalProgram::compile(deployment, &Default::default())?;
    let mut targets = BTreeMap::new();
    for (id, _, _) in program.parts().0.reactor_declarations() {
        let binding = bindings.remove(id).with_context(|| {
            format!("missing generated initializer for {id}. Use #[init] or supply an explicit target factory")
        })?;
        let config = config_expression(binding.config, "crate", id)?;
        targets.insert(
            id.to_string(),
            RunnerTarget {
                state: state_path("crate", binding.module, binding.state),
                constructor: RunnerConstructor::Initialize,
                config,
            },
        );
    }
    super::portable::runner::authored_schedule(&program, targets)
}

/// Reuse target-side configuration syntax for closed and deployed applications.
pub(crate) fn config_expression(
    config: RootConfig,
    root: &str,
    id: &impl std::fmt::Display,
) -> Result<String> {
    Ok(match config {
        RootConfig::Child => String::new(),
        RootConfig::Literal(value) => value,
        RootConfig::Factory(path) => {
            let mut path = syn::parse_str::<syn::Path>(path)?;
            if path.segments[0].ident == "crate" {
                let mut prefix = syn::parse_str::<syn::Path>(root)?;
                prefix.segments.extend(path.segments.into_iter().skip(1));
                path = prefix;
            }
            quote::quote!(#path()).to_string()
        }
        RootConfig::Unsupported => bail!(
            "cannot reconstruct configuration for {id}. Use component_with and config_factory!"
        ),
    })
}
