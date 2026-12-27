//! Complete local deployment ownership and platform registration from the compiled Federate selection.
//!
//! The generated aggregate retains every Enclave and exposes state factories by authored component path.
//! Registration moves those owners through a platform registrar without selecting workers, clocks, or allocation.
//! The same aggregate interface covers one Enclave, multiple Enclaves, and deployments without boundary routes.
//! External input exports retain only endpoints for Enclaves with physical actions.
//! Their public methods name authored destinations independently of the Enclave partition.

use super::super::{bindings::factory_types, deployment::name, indices, input};
use crate::PayloadExports;
use boomerang_builder::compiler::{
    direct_binding_symbol, FederateSlice, ImplementationId, OwnedEnclaveImage,
};
use boomerang_runtime_types::image::*;
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use std::collections::BTreeMap;

/// Emits aggregate resources, application-wide state factories, and typed registration for the selected local Federate.
pub(super) fn render(
    slice: &FederateSlice<'_>,
    exports: &BTreeMap<ImplementationId, PayloadExports>,
    payload_slots: u32,
    composition: bool,
) -> TokenStream {
    let mut factories = Factories::default();
    let mut parts = Parts::default();
    let mut inputs = Inputs::default();
    for image in slice.enclaves() {
        let field = name(image);
        let path = if composition {
            quote!(self::#field)
        } else {
            quote!(self)
        };
        let routed = !image.routes().is_empty();
        let lease = routed.then(|| quote!(L,));
        let lease_args = routed.then(|| quote!(<L>));
        let definition = if composition {
            quote!(#path::Definition #lease_args)
        } else {
            quote!(DeploymentDefinition)
        };
        let offset = factories.signatures.len();
        let local_fields = factories.add(image, exports);
        let generics = (offset..factories.signatures.len()).map(|i| format_ident!("S{i}"));
        let part = quote!(#path::PreparedParts<#lease #(#generics),*>);
        parts.add(image, &field, &path, &part, &definition, &local_fields);
        inputs.register(image, exports, &field, &path, &part, lease_args);
    }

    let routed = slice
        .enclaves()
        .iter()
        .any(|image| !image.routes().is_empty());
    let definitions = factories.definitions(composition);
    let owners = parts.owners(&factories, routed, payload_slots);
    // Placement rejects empty Federates. All members retain the same preparation profile.
    let first = name(
        slice
            .enclaves()
            .first()
            .expect("compiled Federate has an Enclave"),
    );
    let registration = parts.registration(&factories, &inputs, &first);
    let endpoints = inputs.endpoints();
    quote!(#definitions #owners #registration #endpoints)
}

/// State constructor declarations across the selected enclaves.
#[derive(Default)]
struct Factories {
    /// Constructor signatures in reactor order.
    signatures: Vec<TokenStream>,
    /// Factory field names from stable component paths.
    fields: Vec<syn::Ident>,
    /// Field initializers from selected payload exports.
    defaults: Vec<TokenStream>,
    /// Generated descriptions of the reactor that each factory constructs.
    docs: Vec<String>,
}

impl Factories {
    /// Collect constructors for one enclave and return its factory field names.
    fn add(
        &mut self,
        image: &OwnedEnclaveImage,
        exports: &BTreeMap<ImplementationId, PayloadExports>,
    ) -> Vec<syn::Ident> {
        self.signatures
            .extend(factory_types(image, exports).signatures);
        let mut local_fields = Vec::new();
        for row in image.reactors().values() {
            let binding = image
                .required_bindings()
                .get(row.state_binding())
                .expect("checked state binding");
            let factory = format_ident!(
                "{}",
                direct_binding_symbol(BindingKind::StateInitializer, binding.component().path())
            );
            let initializer =
                super::super::initializer(&exports[binding.implementation()], binding);
            self.defaults.push(quote!(#factory: #initializer));
            self.docs.push(format!("Constructs the authored state for reactor `{}` after every Enclave prepares its resources.", binding.component()));
            self.fields.push(factory.clone());
            local_fields.push(factory);
        }
        local_fields
    }

    /// Assign a distinct type parameter to each constructor.
    fn generics(&self, prefix: &str) -> Vec<syn::Ident> {
        (0..self.signatures.len())
            .map(|i| format_ident!("{prefix}{i}"))
            .collect()
    }

    /// Constrain each factory to its required single-use signature.
    fn bounds(&self, generics: &[syn::Ident]) -> Vec<TokenStream> {
        generics
            .iter()
            .zip(&self.signatures)
            .map(|(generic, ty)| quote!(#generic: FnOnce #ty))
            .collect()
    }

    /// Emit the deployment factory bundle for composed applications.
    fn definitions(&self, composition: bool) -> Option<TokenStream> {
        let Self {
            signatures,
            fields,
            docs,
            defaults,
        } = self;
        let generics = self.generics("S");
        let bounds = self.bounds(&generics);
        composition.then(|| {
            quote! {
                /// Deferred constructors for every authored reactor in the selected local deployment.
                /// Fields identify component paths independently of Enclave partitioning.
                /// Pass custom constructors to `DeploymentParts::with_state_factories` before registration.
                #[allow(non_snake_case)]
                pub struct StateFactories<#(#generics = fn #signatures),*> where #(#bounds),* {
                    #(#[doc = #docs] pub #fields: #generics,)*
                }
                impl Default for StateFactories {
                    fn default() -> Self { Self { #(#defaults,)* } }
                }
            }
        })
    }
}

/// Generated preparation and registration code for each selected enclave.
#[derive(Default)]
struct Parts {
    /// Public fields that retain prepared enclave resources.
    fields: Vec<TokenStream>,
    /// Expressions that prepare each enclave with the selected profile.
    defaults: Vec<TokenStream>,
    /// Field expressions that install custom state factories.
    replaced: Vec<TokenStream>,
    /// Prepared resource types for registrar bounds.
    part_types: Vec<TokenStream>,
    /// Schedule expressions for the selected enclave definitions.
    schedules: Vec<TokenStream>,
    /// Schedule and route descriptors for deployment selection.
    selected: Vec<TokenStream>,
}

impl Parts {
    /// Collect the preparation, factory replacement and route expressions for one enclave.
    fn add(
        &mut self,
        image: &OwnedEnclaveImage,
        field: &syn::Ident,
        path: &TokenStream,
        part: &TokenStream,
        definition: &TokenStream,
        local_fields: &[syn::Ident],
    ) {
        let rt = quote!(::boomerang_runtime);
        self.fields.push(quote!(#[doc = "Retained resources for this compiler-selected Enclave; explicit platform assembly can consume them directly."] pub #field: #part));
        self.defaults
            .push(quote!(#field: #path::PreparedParts::prepare(profile)?));
        self.replaced.push(quote!(#field: ::boomerang_runtime::execution::deployment::WithStateFactories::with_state_factories(self.#field, #path::StateFactories { #(#local_fields: factories.#local_fields,)* })));
        self.part_types.push(part.clone());
        let schedule =
            quote!(<#definition as #rt::execution::application::ApplicationDefinition>::schedule());
        self.schedules.push(schedule.clone());
        let keys = image.routes().keys().map(indices::route);
        let registry =
            quote!(<#definition as #rt::execution::application::ApplicationDefinition>::REGISTRY);
        self.selected.push(quote! {
            #rt::execution::deployment::SelectedEnclave {
                image: #schedule,
                routes: ::tinymap::TinyMapRef::from_slice(&[#(#rt::execution::setup::BindingRegistry::route(#registry, #path::#keys)),*]),
            }
        });
    }

    /// Emit deployment resource owners and their preparation methods.
    fn owners(&self, factories: &Factories, routed: bool, payload_slots: u32) -> TokenStream {
        let rt = quote!(::boomerang_runtime);
        let Self {
            fields,
            defaults,
            replaced,
            selected,
            ..
        } = self;
        let signatures = &factories.signatures;
        let generics = factories.generics("S");
        let custom = factories.generics("T");
        let bounds = factories.bounds(&generics);
        let custom_bounds = factories.bounds(&custom);
        let capacity = routed.then(|| quote! {
            if L::CAPACITY < #payload_slots as usize { return Err(#rt::error::SetupError::Capacity { resource: "route payload leases" }); }
        });
        quote! {
            /// Complete validated local deployment with deferred authored state construction.
            /// Pass this owner to the platform runner without enumerating its Enclave fields.
            /// `L` selects lease policy even when this topology needs no source pools.
            #[allow(non_snake_case)]
            pub struct DeploymentParts<L: #rt::storage::LeaseStorage, #(#generics = fn #signatures),*>
            where #(#bounds),* {
                #(#fields,)*
                marker: core::marker::PhantomData<fn() -> L>,
            }
            #[allow(non_snake_case)]
            impl<L: #rt::storage::LeaseStorage> #rt::execution::deployment::PrepareDeployment for DeploymentParts<L> {
                /// Validates all selected schedules, routes, identities, and capacities before any authored factory executes.
                /// `profile` supplies the execution epoch and common timing permissions for all retained members.
                fn prepare(profile: #rt::execution::setup::ExecutionProfile) -> Result<Self, #rt::error::SetupError<'static>> {
                    #capacity
                    let parts = Self { #(#defaults,)* marker: core::marker::PhantomData };
                    #rt::execution::deployment::validate_local_routes(&[#(#selected),*])?;
                    Ok(parts)
                }
            }
            #[allow(non_snake_case)]
            impl<L: #rt::storage::LeaseStorage, #(#generics,)* #(#custom),*> #rt::execution::deployment::WithStateFactories<StateFactories<#(#custom),*>> for DeploymentParts<L, #(#generics),*>
            where #(#bounds,)* #(#custom_bounds),* {
                type Parts = DeploymentParts<L, #(#custom),*>;
                /// Replaces all authored constructors without invoking either the previous or replacement factories.
                /// `factories` names reactor instances independently of their compiled Enclave assignment.
                fn with_state_factories(self, factories: StateFactories<#(#custom),*>) -> Self::Parts {
                    DeploymentParts { #(#replaced,)* marker: core::marker::PhantomData }
                }
            }
        }
    }

    /// Generate registration of prepared enclaves and their external inputs.
    fn registration(
        &self,
        factories: &Factories,
        inputs: &Inputs,
        first: &syn::Ident,
    ) -> TokenStream {
        let rt = quote!(::boomerang_runtime);
        let Self {
            part_types,
            schedules,
            ..
        } = self;
        let Inputs {
            types: input_types,
            fields: input_fields,
            register,
            ..
        } = inputs;
        let generics = factories.generics("S");
        let bounds = factories.bounds(&generics);
        quote! {
            impl<L: #rt::storage::LeaseStorage, R, #(#generics),*> #rt::execution::deployment::PreparedDeployment<R> for DeploymentParts<L, #(#generics),*>
            where #(#bounds,)* #(#part_types: #rt::execution::deployment::PreparedEnclave,)* #(R: #rt::execution::deployment::EnclaveRegistrar<#part_types>,)* {
                type Inputs = DeploymentInputs<L, #(#input_types),*>;
                fn epoch(&self) -> #rt::time::ExecutionEpoch {
                    self.#first.execution_resources.profile().epoch
                }
                fn visit_enclaves(&self, mut visit: impl FnMut(::boomerang_runtime_types::image::LocalScheduleView<'static>)) { #(visit(#schedules);)* }
                fn register(self, registrar: &mut R, configuration: &R::Configuration) -> Result<Self::Inputs, R::Error> {
                    #(#register)*
                    Ok(DeploymentInputs { #(#input_fields,)* marker: core::marker::PhantomData })
                }
            }
        }
    }
}

/// Generated endpoint declarations and registration steps for the deployment.
#[derive(Default)]
struct Inputs {
    /// Type parameters for enclaves with physical inputs.
    parameters: Vec<syn::Ident>,
    /// Private endpoint fields in registration order.
    fields: Vec<syn::Ident>,
    /// Endpoint types supplied by each enclave registrar.
    types: Vec<TokenStream>,
    /// Constraints that match endpoint values to enclave ingress types.
    bounds: Vec<TokenStream>,
    /// Typed submission methods for physical actions.
    methods: Vec<TokenStream>,
    /// Registration statements for every selected enclave.
    register: Vec<TokenStream>,
}

impl Inputs {
    /// Register one enclave and retain its endpoint if it accepts physical actions.
    fn register(
        &mut self,
        image: &OwnedEnclaveImage,
        exports: &BTreeMap<ImplementationId, PayloadExports>,
        field: &syn::Ident,
        path: &TokenStream,
        part: &TokenStream,
        lease_args: Option<TokenStream>,
    ) {
        let rt = quote!(::boomerang_runtime);
        let actions = image
            .actions()
            .iter()
            .filter(|(_, row)| input::physical_action(row))
            .collect::<Vec<_>>();
        if actions.is_empty() {
            self.register.push(quote!(let _ = <R as #rt::execution::deployment::EnclaveRegistrar<#part>>::register_enclave(registrar, self.#field, configuration)?;));
            return;
        }
        let endpoint = format_ident!("endpoint{}", self.parameters.len());
        let parameter = format_ident!("I{}", self.parameters.len());
        self.parameters.push(parameter.clone());
        self.fields.push(endpoint.clone());
        self.types
            .push(quote!(<R as #rt::execution::deployment::EnclaveRegistrar<#part>>::Inputs));
        self.bounds.push(quote!(#parameter: #rt::execution::input::InputEndpoint<Value = #path::IngressValue #lease_args>));
        self.register.push(quote!(let #endpoint = <R as #rt::execution::deployment::EnclaveRegistrar<#part>>::register_enclave(registrar, self.#field, configuration)?;));
        for (action, row) in actions {
            let binding = row.binding().expect("physical action binding");
            self.methods.push(input::submit_method(
                image, exports, path, &endpoint, action, binding,
            ));
        }
    }

    /// Emit the deployment input bundle and its readiness check.
    fn endpoints(&self) -> TokenStream {
        let rt = quote!(::boomerang_runtime);
        let Self {
            parameters: input_parameters,
            fields: input_fields,
            bounds: input_bounds,
            methods: input_methods,
            ..
        } = self;
        let readiness = (!input_fields.is_empty()).then(|| quote! {
            /// Returns whether startup released external input access for every exported destination.
            /// Later execution failure does not reverse that completed startup milestone.
            pub fn is_ready(&self) -> bool { true #(&& #rt::execution::input::InputEndpoint::is_ready(&self.#input_fields))* }
        });
        quote! {
            /// Typed external inputs for authored actions in this deployment.
            /// Private endpoints follow compiled Enclave placement; public method names follow authored component paths.
            pub struct DeploymentInputs<L: #rt::storage::LeaseStorage, #(#input_parameters),*> {
                #(#input_fields: #input_parameters,)*
                marker: core::marker::PhantomData<fn() -> L>,
            }
            impl<L: #rt::storage::LeaseStorage, #(#input_parameters: Clone),*> Clone for DeploymentInputs<L, #(#input_parameters),*> {
                fn clone(&self) -> Self { Self { #(#input_fields: self.#input_fields.clone(),)* marker: core::marker::PhantomData } }
            }
            #[allow(irrefutable_let_patterns)]
            impl<L: #rt::storage::LeaseStorage, #(#input_parameters),*> DeploymentInputs<L, #(#input_parameters),*>
            where #(#input_bounds),* {
                #readiness
                #(#input_methods)*
            }
        }
    }
}
