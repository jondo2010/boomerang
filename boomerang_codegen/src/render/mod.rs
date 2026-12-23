//! Shared source generation from validated builder models and explicit payload paths.
//! Application entry points own startup policy; these functions emit only definitions.
pub(crate) mod authored;
pub use authored::authored_schedule;
mod image;
pub(crate) mod indices;
/// Explicit replacement generation without legacy bindings.
pub(crate) mod portable;
use anyhow::{Context, Result};
use boomerang_builder::compiler::{ComponentInstanceId, FederateSlice};
use proc_macro2::TokenStream;
use std::collections::BTreeMap;

/// Runtime capabilities installed by the application's startup code.
#[derive(Debug, Default)]
pub struct BindingConfiguration {
    /// Component instance to runtime source key, assigned by application configuration.
    pub sources: BTreeMap<ComponentInstanceId, u32>,
    /// The application installs a manual clock before execution.
    pub manual_clock: bool,
}
impl BindingConfiguration {
    /// Reject unsupported manual clock and source services before generation.
    pub(crate) fn validate_services(&self) -> Result<(), crate::CompilationError> {
        if self.manual_clock || !self.sources.is_empty() {
            return Err(crate::CompilationError::new(
                crate::Stage::Lower,
                crate::DiagnosticCode::InvalidInput,
                "generation does not support optional clock or source services",
            ));
        }
        Ok(())
    }
}
/// Format and validate generated Rust before returning it to a publisher.
pub fn format_rust(tokens: TokenStream) -> Result<String> {
    let file = syn::parse2(tokens).context("generated Rust syntax is invalid")?;
    Ok(prettyplease::unparse(&file))
}
/// Render only the canonical immutable scheduler tables for identity hashing.
pub fn image_fingerprint_input(slice: &FederateSlice<'_>) -> Result<String> {
    let mut tables = image::render_federate(slice);
    for (index, enclave) in slice.enclaves().iter().enumerate() {
        tables.extend(enclave.with_image(|image| {
            image::render_enclave_image(index, &image, &indices::KeySpace::Inline)
        }));
    }
    format_rust(tables)
}
pub use portable::{local_runner, local_runner_with_payloads, RunnerConstructor, RunnerTarget};

#[cfg(test)]
mod tests {
    use quote::quote;

    use crate::render::format_rust;

    /// Confirms malformed structural output fails at the publication boundary.
    #[test]
    fn malformed_generated_tokens_are_rejected_before_publication() {
        let error = format_rust(quote!(fn incomplete)).unwrap_err();

        assert!(
            error.to_string().contains("generated Rust syntax"),
            "{error:#}"
        );
    }
}
