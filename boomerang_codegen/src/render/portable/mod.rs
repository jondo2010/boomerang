//! Replacement images, companions, concrete callback bindings, and checked application ownership.
//!
//! A single route-less Enclave retains the standalone `GeneratedApplication` interface.
//! Local deployments emit one module per Enclave and named `DeploymentParts` for application-owned platform assembly.
//! Each module combines scheduler tables, concrete callback storage, and typed input conversions.
//! Route publishers select concrete peer types while runtime operations retain scheduling and payload ownership rules.
//! The `construction` renderer emits whole-Enclave owners, deferred state factories, and shared phased construction implementations.
//! Hosted builds explicitly add a generated Federate runner implementation.
use super::indices;
use crate::{PayloadExports, PortableOptions};
use boomerang_builder::compiler::{
    local::OwnedLocalSchedule, FederateSlice, ImplementationId, RequiredBinding, StablePathSegment,
};
use boomerang_runtime_types::binding::DescriptorFingerprint;
use proc_macro2::TokenStream;
use quote::quote;
use std::collections::BTreeMap;

/// Match the inherent adapter emitted by the reactions macro, including raw identifiers.
fn reaction_adapter(name: &str) -> proc_macro2::Ident {
    quote::format_ident!("__boomerang_invoke_{}", name.trim_start_matches("r#"))
}

mod application;
mod bindings;
mod companion;
mod construction;
mod deployment;
mod distributed;
mod hosted;
mod input;
mod resources;
mod storage;

pub(crate) use hosted::hosted;

/// Render the selected replacement seam without a legacy import or execution fallback.
pub(crate) fn render(
    slice: &FederateSlice<'_>,
    fingerprints: &BTreeMap<ImplementationId, DescriptorFingerprint>,
    exports: &BTreeMap<ImplementationId, PayloadExports>,
    options: &PortableOptions,
    companions: &[OwnedLocalSchedule],
    distributed: Option<&boomerang_builder::compiler::OwnedCompiledDeployment>,
    output: crate::application::MemberOutput<'_>,
) -> anyhow::Result<TokenStream> {
    use crate::application::MemberOutput;
    for binding in slice
        .enclaves()
        .iter()
        .flat_map(|image| image.required_bindings().iter())
    {
        let boomerang_builder::compiler::RequiredBinding::State {
            component,
            initializer: Some(required),
            ..
        } = binding
        else {
            continue;
        };
        // Each generated constructor needs a transport for every resolved action.
        for action in &required.actions {
            let bound = exports
                .get(binding.implementation())
                .and_then(|export| export.authored.as_ref())
                .is_some_and(|target| {
                    target
                        .senders
                        .contains_key(&(component.clone(), action.slot.clone()))
                });
            if !bound {
                let error =
                    anyhow::anyhow!("missing physical sender for {component}/{}", action.slot);
                return Err(crate::CompilationError::render_binding(error, binding).into());
            }
        }
        if required.clock_control || required.output_observer || required.source.is_some() {
            let error = anyhow::anyhow!(
                "component '{component}' requests unsupported initializer capabilities (clock control, source admission or output observation)"
            );
            return Err(crate::CompilationError::render_binding(error, binding).into());
        }
    }
    let resource_manifest = match output {
        MemberOutput::Portable(manifest) => manifest,
        MemberOutput::Hosted | MemberOutput::HostedLocal => None,
    };
    let composition = distributed.is_some()
        || slice.enclaves().len() > 1
        || slice
            .enclaves()
            .iter()
            .any(|image| !image.routes().is_empty());
    anyhow::ensure!(
        !composition || resource_manifest.is_none(),
        "multi-Enclave resource manifests require a platform layout selection"
    );
    let imports = quote! {
        use ::boomerang_runtime as runtime;
        use ::boomerang_runtime_types::image::*;
        use ::tinymap::{IndexSpan, SliceRange, TinyMapRef};
    };
    let mut definitions = Vec::new();
    for (image, local) in slice.enclaves().iter().zip(companions) {
        let namespace = indices::KeySpace::local();
        let (keys, tables) = image.with_image(|image| {
            let visibility = composition.then(|| quote!(pub(super)));
            (
                namespace.enclave_keys(&image, None, quote!(#visibility)),
                super::image::render_enclave_image(0, &image, &namespace),
            )
        });
        let companion = companion::render(local);
        let storage = storage::render(image, local);
        let bindings = bindings::render(
            image,
            exports,
            options,
            local.capacities,
            matches!(output, MemberOutput::Hosted),
        )?;
        let resources =
            resource_manifest.map(|path| resources::render(image, exports, options, local, path));
        let inputs = input::composition(image, exports);
        let (prepared, registry) = if let Some(deployment) = distributed {
            distributed::enclave(deployment, slice, image, exports)?
        } else {
            let parts =
                construction::enclave_parts(image, slice, exports, composition, local.capacities)?;
            if composition {
                let publishers = deployment::publishers(image, slice, exports)?;
                let registry = deployment::registry(image, slice, exports, &[])?;
                (quote!(#parts #publishers), registry)
            } else {
                (parts, TokenStream::new())
            }
        };
        let application =
            application::render(image, exports, fingerprints, options, registry, composition);
        let body = quote! { #keys #tables #companion #storage #bindings #application #resources #prepared #inputs };
        definitions.push(if composition {
            let name = deployment::name(image);
            let doc = format!(
                "Portable definition and prepared resources for Enclave `{}`.",
                image.id()
            );
            quote! { #[doc = #doc] #[allow(non_snake_case)] pub mod #name { #imports #body } }
        } else {
            body
        });
    }
    let parts = if distributed.is_some() {
        distributed::member(slice, options.payload_slots)
    } else {
        construction::parts(slice, exports, options.payload_slots, composition)
    };
    let shared_imports = (!composition).then_some(imports);
    Ok(quote! {
        #shared_imports
        #(#definitions)*
        #parts
    })
}

pub(super) mod runner;
pub use runner::{local_runner, local_runner_with_payloads, RunnerConstructor, RunnerTarget};

/// Select the authored initializer or the exported state constructor.
fn initializer(exports: &PayloadExports, binding: &RequiredBinding) -> TokenStream {
    let path = &exports.path;
    if let Some(target) = &exports.authored {
        let api = &target.facade;
        if let RequiredBinding::State {
            component,
            initializer: Some(required),
            ..
        } = binding
        {
            if !required.actions.is_empty() {
                let senders = required.actions.iter().map(|action| {
                    let submit = &target.senders[&(component.clone(), action.slot.clone())];
                    let index = action.index.as_u32();
                    quote!(#api::PhysicalSender::from_platform(epoch.0, |epoch, value| {
                        #submit(::boomerang_runtime::time::ExecutionEpoch(epoch),
                            ::boomerang_runtime_types::image::ActionIndex::new(#index), value)
                    }))
                });
                return quote!(|config, epoch: ::boomerang_runtime::time::ExecutionEpoch|
                    <#path as #api::InitializeWithSenders>::initialize_with_senders(config, (#(#senders,)*)));
            }
        }
        return quote!(<#path as #api::Initialize>::initialize);
    }
    let symbol = quote::format_ident!("{}", binding.symbol());
    quote!(#path::#symbol)
}

/// Resolve a required binding to a typed authoring path or an exported symbol.
fn binding_path(exports: &PayloadExports, binding: &RequiredBinding) -> TokenStream {
    let path = &exports.path;
    if let Some(target) = &exports.authored {
        let api = &target.facade;
        match binding {
            RequiredBinding::Port { port, .. } => {
                let StablePathSegment::Name(field) = &port.path().segments()[1] else {
                    unreachable!("validated port field")
                };
                let key = field.bytes();
                return quote!(<<<<#path as #api::Describe>::Declaration as #api::Reactor>::Interface as #api::check::Field<(#(#api::check::Byte<#key>,)*)>>::Resource as #api::check::PortValue>::Value);
            }
            RequiredBinding::Action { action, .. } => {
                let StablePathSegment::Name(field) = &action.path().segments()[1] else {
                    unreachable!("validated action field")
                };
                let key = field.bytes();
                return quote!(<<<<#path as #api::Describe>::Declaration as #api::Reactor>::Resources as #api::check::Field<(#(#api::check::Byte<#key>,)*)>>::Resource as #api::check::ActionValue>::Value);
            }
            RequiredBinding::State { .. } => return initializer(exports, binding),
            _ => {}
        }
    }
    let symbol = quote::format_ident!("{}", binding.symbol());
    quote!(#path::#symbol)
}
