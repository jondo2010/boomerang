//! State factories, split reactor borrows, and binding resource initialization.
use super::{PayloadExports, RenderContext};
use boomerang_builder::compiler::{direct_binding_symbol, ImplementationId, OwnedEnclaveImage};
use boomerang_runtime_types::image::BindingKind;
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use std::collections::BTreeMap;

/// State factory type parameters shared by callback and whole-Enclave construction renderers.
pub(in crate::render::portable) struct FactoryTypes {
    /// Concrete authored state types in reactor order.
    pub state_types: Vec<TokenStream>,
    /// Argument and return types for each deferred constructor.
    pub signatures: Vec<TokenStream>,
    /// Closure type parameters in the same order.
    pub factory_generics: Vec<syn::Ident>,
    /// Required constructor signature for each state type.
    pub factory_bounds: Vec<TokenStream>,
}

/// Keep the original factory signature when the initializer requests no physical inputs.
fn needs_epoch(binding: &boomerang_builder::compiler::RequiredBinding) -> bool {
    matches!(binding, boomerang_builder::compiler::RequiredBinding::State { initializer: Some(required), .. } if !required.actions.is_empty())
}

/// Resolves state factory types without executing authored constructors.
pub(in crate::render::portable) fn factory_types(
    image: &OwnedEnclaveImage,
    exports: &BTreeMap<ImplementationId, PayloadExports>,
) -> FactoryTypes {
    let state_types = image
        .reactors()
        .iter()
        .map(|(_, row)| {
            let binding = image
                .required_bindings()
                .get(row.state_binding())
                .expect("checked state binding");
            let namespace = &exports[binding.implementation()].path;
            if exports[binding.implementation()].authored.is_some() {
                return quote!(#namespace);
            }
            let ty = format_ident!("type_{}", binding.symbol());
            quote!(#namespace::#ty)
        })
        .collect::<Vec<_>>();
    let factory_generics = image
        .reactors()
        .keys()
        .map(|key| format_ident!("S{}", key.as_u32()))
        .collect::<Vec<_>>();
    let signatures = image.reactors().values().zip(&state_types).map(|(row, ty)| {
        let binding = image.required_bindings().get(row.state_binding()).expect("checked binding");
        if let Some(target) = &exports[binding.implementation()].authored {
            let api = &target.facade;
            let epoch = needs_epoch(binding).then(|| quote!(, ::boomerang_runtime::time::ExecutionEpoch));
            quote!((<<#ty as #api::Describe>::Declaration as #api::Reactor>::Config #epoch) -> Result<#ty, #api::Error>)
        } else {
            quote!(() -> #ty)
        }
    }).collect::<Vec<_>>();
    let factory_bounds = factory_generics
        .iter()
        .zip(&signatures)
        .map(|(generic, signature)| quote!(#generic: FnOnce #signature))
        .collect::<Vec<_>>();
    FactoryTypes {
        state_types,
        signatures,
        factory_generics,
        factory_bounds,
    }
}

/// Generated reactor state owners and initialization code.
pub(super) struct States {
    /// State factories, state owners, and split reactor borrows.
    pub definitions: TokenStream,
    /// Preparation and initialization methods for binding resources.
    pub resources: TokenStream,
    /// Convenience constructor for bindings without route leases.
    pub default_constructor: Option<TokenStream>,
    /// Type that owns the reactor state and any current-tag port tables.
    pub state_owner: TokenStream,
}

/// Renders separately owned reactor state and its construction methods.
pub(super) fn render(context: &RenderContext<'_>, outbound: bool, checks: TokenStream) -> States {
    let RenderContext {
        image,
        factories,
        state_fields,
        direct_ports,
        routed,
        parameters,
        type_arguments,
        payloads,
        commands,
        ..
    } = context;
    let FactoryTypes {
        state_types,
        signatures,
        factory_generics,
        factory_bounds,
    } = factories;
    let initializers = image
        .reactors()
        .values()
        .map(|row| context.path(row.state_binding()))
        .collect::<Vec<_>>();
    let factory_fields = image
        .reactors()
        .values()
        .map(|row| {
            let binding = image
                .required_bindings()
                .get(row.state_binding())
                .expect("checked state binding");
            format_ident!(
                "{}",
                direct_binding_symbol(BindingKind::StateInitializer, binding.component().path())
            )
        })
        .collect::<Vec<_>>();
    let factory_docs = image
        .reactors()
        .values()
        .zip(&factory_fields)
        .map(|(row, field)| {
            let binding = image.required_bindings().get(row.state_binding()).expect("checked state binding");
            format!("Factory for component `{}`. Set `{field}` to a closure that returns its concrete state.", binding.component())
        })
        .collect::<Vec<_>>();
    let current_field = direct_ports.then(|| quote!(current: CurrentPorts,));
    let state_owner = if *direct_ports {
        quote!(BindingStates)
    } else {
        quote!(States)
    };
    let configs = image
        .reactor_declarations()
        .enumerate()
        .map(|(index, (id, _, _))| (id, format_ident!("configured_{index}")))
        .collect::<BTreeMap<_, _>>();
    let calls = image.reactors().values().zip(&factory_fields).map(|(row, field)| {
        let binding = image.required_bindings().get(row.state_binding()).expect("checked binding");
        if let Some(name) = configs.get(binding.component()) {
            let epoch = needs_epoch(binding).then(|| quote!(, _initialization.epoch()));
            quote!((factories.#field)(self.1.#name #epoch).map_err(|_| runtime::error::ExecutionError::Invocation)?)
        } else {
            quote!((factories.#field)())
        }
    }).collect::<Vec<_>>();
    let state_init = if *direct_ports {
        quote!(BindingStates { current: Default::default(), authored: States { #(#state_fields: #calls,)* } })
    } else {
        quote!(States { #(#state_fields: #calls,)* })
    };
    let split_default = direct_ports.then(|| quote!(current: None,));
    let split_field = direct_ports.then(|| quote!(current: Option<&'a CurrentPorts>,));
    let binding_states = direct_ports.then(|| {
        quote! {
            struct BindingStates { authored: States, #current_field }
            impl core::ops::Deref for BindingStates {
                type Target = States;
                fn deref(&self) -> &States { &self.authored }
            }
            impl BindingStates {
                #[allow(dead_code)]
                fn split(&mut self) -> InvocationBorrows<'_> {
                    let mut borrows = self.authored.split();
                    borrows.current = Some(&self.current);
                    borrows
                }
            }
        }
    });
    let lease_argument = outbound.then(|| quote!(, leases: LeasePools<L>));
    let lease_initializer = outbound.then(|| quote!(routes: (), leases,));
    let lease_docs = if outbound {
        "`leases` supplies explicit backing for each outbound source port. Field names encode the authored component and descriptor port paths. Each pool must use the same execution epoch and selected storage policy."
    } else {
        "This Enclave has no outbound source pool argument."
    };
    let default_constructor = (!routed).then(|| quote! {
        /// Prepares payload slots for the context's epoch and invokes `factories` immediately.
        /// Deployment construction instead retains `BindingResources` until every member completes preflight.
        /// Only a validated runtime initialization callback supplies `initialization`.
        pub fn new<#(#factory_generics),*>(initialization: &runtime::execution::application::InitializationContext, factories: StateFactories<#(#factory_generics),*>) -> Result<Self, runtime::error::ExecutionError>
        where #(#factory_bounds),* {
            BindingResources::prepare(initialization.epoch())?.try_initialize(initialization, factories)
        }
    });

    let definitions = quote! {
        /// Typed per-component state factories. Construction invokes no factory.
        /// Field names encode stable component paths with the `state_` prefix.
        #[allow(non_snake_case)]
        pub struct StateFactories<#(#factory_generics = fn #signatures),*>
        where #(#factory_bounds),* {
            #(#[doc = #factory_docs] pub #factory_fields: #factory_generics,)*
        }
        impl Default for StateFactories {
            fn default() -> Self { Self { #(#factory_fields: #initializers,)* } }
        }
        /// Concrete per-instance state with no erased or shared application storage.
        pub struct States { #(#[doc = "Independently initialized reactor state."] #state_fields: #state_types,)* }
        impl States {
            /// Borrow each reactor separately for one checked invocation preparation session.
            pub fn split(&mut self) -> InvocationBorrows<'_> {
                InvocationBorrows { #split_default #(#state_fields: Some(&mut self.#state_fields),)* }
            }
        }
        /// Disjoint state references. Each reactor can enter at most one frame per session.
        pub struct InvocationBorrows<'a> { #split_field #(#[doc = "Remaining exclusive reactor state borrow."] #state_fields: Option<&'a mut #state_types>,)* }

        #binding_states
    };
    let lease_arg = outbound.then(|| quote!(, leases));
    let compatibility = configs.is_empty().then(|| quote! {
        /// Construct infallible explicit payload exports.
        pub fn initialize<#(#factory_generics),*>(self, initialization: &runtime::execution::application::InitializationContext, factories: StateFactories<#(#factory_generics),*> #lease_argument) -> ApplicationBindings #type_arguments
        where #(#factory_bounds),* {
            self.try_initialize(initialization, factories #lease_arg).expect("infallible payload exports")
        }
    });
    let resources = quote! {
        #checks
        /// Prepared payload slots and callback journal without authored reactor state.
        /// Generated deployment parts retain this owner across platform resource preparation.
        pub struct BindingResources #parameters (runtime::execution::driver::PreparedCallbackStorage<Payload #type_arguments, #payloads, #commands>, PreparedConfigs);
        impl #parameters BindingResources #type_arguments {
            /// Creates bounded payload slots for `epoch` before any state factory executes.
            pub fn prepare(epoch: runtime::time::ExecutionEpoch) -> Result<Self, runtime::error::ExecutionError> {
                Ok(Self(runtime::execution::driver::PreparedCallbackStorage::prepare(epoch)?, prepare_configs()?))
            }
            #compatibility
            /// Consumes prepared slots and invokes `factories` to create each reactor's authored state.
            /// Whole-Enclave registration calls this low-level constructor internally.
            ///
            /// `initialization` borrows the runtime's validated context after the resource barrier.
            /// Hosted custom setup obtains it through `FactoryContext::initialization`.
            /// `factories` supplies one named closure per reactor instance; this call invokes each closure exactly once.
            /// `StateFactories::default()` selects the constructors from the authored declarations.
            #[doc = #lease_docs]
            #[allow(clippy::unit_arg)]
            pub fn try_initialize<#(#factory_generics),*>(self, _initialization: &runtime::execution::application::InitializationContext, factories: StateFactories<#(#factory_generics),*> #lease_argument) -> Result<ApplicationBindings #type_arguments, runtime::error::ExecutionError>
            where #(#factory_bounds),* {
                Ok(ApplicationBindings { storage: self.0.activate(), #lease_initializer states: #state_init })
            }
        }

    };
    States {
        definitions,
        resources,
        default_constructor,
        state_owner,
    }
}
