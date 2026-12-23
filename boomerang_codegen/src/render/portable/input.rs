//! Typed native inputs connect authored names to runtime admission and concrete payload variants.
//!
//! Standalone applications receive methods that submit directly through their application owner.
//! Deployment composition instead emits `Inputs`, which wraps an application-supplied transport closure.
//! The closure selects platform admission and clock access without exposing lifecycle control to input producers.
//! Worker-side conversions move accepted action values or route leases into the destination's concrete payload slots.
use super::{bindings::local_path, indices};
use crate::PayloadExports;
use boomerang_builder::compiler::{
    direct_binding_symbol, ImplementationId, OwnedEnclaveImage, RequiredBinding,
};
use boomerang_runtime_types::image::*;
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use std::collections::BTreeMap;

/// Returns whether native input producers can submit this action.
pub(super) fn physical_action(action: &ActionImage) -> bool {
    matches!(
        action.timing(),
        ActionTiming::Standard {
            domain: TimingDomain::Physical,
            ..
        }
    )
}

/// Generated names and payload type for a physical input action.
struct NativeInput {
    /// Expression for the compiled action index.
    index: TokenStream,
    /// Payload variant that carries the action value.
    variant: syn::Ident,
    /// Public submission method derived from the component and action names.
    method: syn::Ident,
    /// Concrete Rust type of the submitted value.
    ty: TokenStream,
}

impl NativeInput {
    /// Derive submission names from the stable binding and compiled index.
    fn new(key: ActionIndex, binding: &RequiredBinding, ty: TokenStream) -> Self {
        let component = direct_binding_symbol(BindingKind::Action, binding.component().path());
        let method = format_ident!(
            "submit_{}_{}",
            component.strip_prefix("action_").expect("action prefix"),
            binding.symbol()
        );
        Self {
            index: indices::action(key),
            variant: format_ident!("A{}", key.as_u32()),
            method,
            ty,
        }
    }

    /// Emit the standalone storage binding and its submission method.
    fn standalone(&self) -> (TokenStream, TokenStream) {
        let Self {
            index,
            variant,
            method,
            ty,
        } = self;
        let binding = quote! {
            impl runtime::execution::input::InputBinding<{ #index.as_u32() }> for ApplicationBindings {
                type Value = #ty;
                #[allow(unreachable_patterns)]
                fn insert_input(&mut self, value: Self::Value) -> Result<runtime::storage::PayloadHandle, (runtime::error::ExecutionError, Self::Value)> {
                    match self.storage.pool.insert(Payload::#variant(value)) {
                        Ok(payload) => Ok(payload),
                        Err((cause, Payload::#variant(value))) => Err((cause, value)),
                        Err(_) => unreachable!("generated native payload variant"),
                    }
                }
                fn take_input(&mut self, payload: runtime::storage::PayloadHandle) -> Self::Value {
                    match self.storage.pool.take(payload) {
                        Ok(Payload::#variant(value)) => value,
                        _ => unreachable!("generated native ownership"),
                    }
                }
            }
        };
        let submit = quote! {
            /// Submit this native destination through the runtime's owned admission protocol.
            #[allow(non_snake_case)]
            pub fn #method(&mut self, value: #ty) -> Result<(), runtime::execution::input::InputRejection<#ty>> {
                self.inner.submit::<{ #index.as_u32() }>(value)
            }
        };
        (binding, submit)
    }

    /// Generate a transport submission method that returns rejected values.
    fn transport_method(&self) -> TokenStream {
        let Self {
            index,
            variant,
            method,
            ty,
        } = self;
        quote! {
            /// Transfers this action's typed `value` through the application-selected transport.
            /// Rejection returns the original value. Transport acceptance follows the selected platform's admission contract.
            #[allow(non_snake_case)]
            pub fn #method(&mut self, value: #ty) -> Result<(), runtime::execution::input::InputRejection<#ty>> {
                (self.sender)(#index, IngressValue::#variant(value)).map_err(|rejected| {
                    let IngressValue::#variant(value) = rejected.value else { unreachable!("transport preserves rejected input variant") };
                    runtime::execution::input::InputRejection { cause: rejected.cause, value }
                })
            }
        }
    }
}

/// Render payload adapters and named methods for compiled native destinations.
pub(super) fn render(
    image: &OwnedEnclaveImage,
    exports: &BTreeMap<ImplementationId, PayloadExports>,
) -> (TokenStream, TokenStream) {
    image
        .actions()
        .iter()
        .filter(|(_, action)| physical_action(action))
        .filter_map(|(key, action)| {
            let binding = image
                .required_bindings()
                .get(action.binding()?)
                .expect("checked native binding");
            Some(
                NativeInput::new(key, binding, local_path(image, exports, action.binding()?))
                    .standalone(),
            )
        })
        .unzip()
}

/// Converts an accepted ingress variant into a payload slot.
/// The pool returns the original variant when insertion fails.
fn insert_case(index: &TokenStream, ingress: &syn::Ident, payload: &syn::Ident) -> TokenStream {
    quote! {
        (#index, IngressValue::#ingress(value)) => self.storage.pool.insert(Payload::#payload(value)).map_err(|(error, value)| {
            let Payload::#payload(value) = value else { unreachable!("insert preserves generated payload variant") };
            (error, IngressValue::#ingress(value))
        })
    }
}

/// Dispatch matching input values and return unmatched values with an identity error.
fn insert_body(key: syn::Ident, cases: &[TokenStream]) -> TokenStream {
    if cases.is_empty() {
        quote! { let _ = #key; Err((runtime::error::ExecutionError::StaleIdentity, value)) }
    } else {
        quote! { match (#key, value) { #(#cases,)* (_, value) => Err((runtime::error::ExecutionError::StaleIdentity, value)) } }
    }
}

/// Emit a transport wrapper only for enclaves with native inputs.
fn transport_inputs(routed: bool, methods: &[TokenStream]) -> TokenStream {
    if methods.is_empty() {
        return TokenStream::new();
    }
    let arguments = routed.then(|| quote!(<L>));
    let lease_parameter = routed.then(|| quote!(L: runtime::storage::LeaseStorage,));
    let lease_argument = routed.then(|| quote!(L,));
    quote! {
        /// Typed native submission authority. This export supplies no stop, progress, finality, or coordination methods.
        /// Application wiring captures its platform sender and clock inside the supplied transport closure.
        pub struct Inputs<#lease_parameter S> {
            sender: S,
            marker: core::marker::PhantomData<fn() -> IngressValue #arguments>,
        }
        #[allow(irrefutable_let_patterns)]
        impl<#lease_parameter S> Inputs<#lease_argument S>
        where S: FnMut(ActionIndex, IngressValue #arguments) -> Result<(), runtime::execution::input::InputRejection<IngressValue #arguments>> {
            /// Wraps application-selected `sender` without exposing its control interfaces.
            pub fn new(sender: S) -> Self { Self { sender, marker: core::marker::PhantomData } }
            #(#methods)*
        }
    }
}

/// Emits transport-independent input exports and checked worker-side payload conversions.
pub(super) fn composition(
    image: &OwnedEnclaveImage,
    exports: &BTreeMap<ImplementationId, PayloadExports>,
) -> TokenStream {
    let routed = !image.routes().is_empty();
    let parameters = routed.then(|| quote!(<L: runtime::storage::LeaseStorage>));
    let arguments = routed.then(|| quote!(<L>));
    let mut variants = Vec::new();
    let mut actions = Vec::new();
    let mut methods = Vec::new();
    for (key, action) in image
        .actions()
        .iter()
        .filter(|(_, action)| physical_action(action))
    {
        let binding = image
            .required_bindings()
            .get(action.binding().expect("physical action binding"))
            .expect("checked native binding");
        let input = NativeInput::new(
            key,
            binding,
            local_path(
                image,
                exports,
                action.binding().expect("physical action binding"),
            ),
        );
        let NativeInput {
            index, variant, ty, ..
        } = &input;
        variants.push(
            quote!(#[doc = "Owned native action value awaiting worker validation."] #variant(#ty)),
        );
        actions.push(insert_case(index, variant, variant));
        methods.push(input.transport_method());
    }
    let mut routes = Vec::new();
    for (key, row) in image
        .routes()
        .iter()
        .filter(|(_, row)| row.direction() == RouteDirection::Inbound)
    {
        let index = indices::route(key);
        let variant = format_ident!("R{}", key.as_u32());
        let port = format_ident!("P{}", row.local_port().as_u32());
        let ty = local_path(image, exports, image.ports()[row.local_port()].binding());
        variants.push(quote!(#[doc = "Retained immutable payload for this inbound route."] #variant(L::Lease<#ty>)));
        routes.push(insert_case(&index, &variant, &port));
    }
    let action_body = insert_body(format_ident!("action"), &actions);
    let route_body = insert_body(format_ident!("route"), &routes);
    // Only inbound variants carry a lease type.
    let marker = (routed && routes.is_empty())
        .then(|| quote!(#[doc(hidden)] __Lease(core::marker::PhantomData<fn() -> L>),));
    let (binding_parameters, binding_arguments) =
        super::bindings::binding_generics(image, quote!(R));
    let inputs = transport_inputs(routed, &methods);
    quote! {
        /// Owned values accepted by this Enclave's bounded ingress backing.
        /// Native actions contain concrete values. Routes contain immutable leases from the source backing.
        pub enum IngressValue #parameters { #(#variants,)* #marker }
        #[allow(irrefutable_let_patterns)]
        impl #binding_parameters runtime::execution::ingress::IngressBinding<IngressValue #arguments> for ApplicationBindings #binding_arguments {
            #[allow(unreachable_patterns)]
            fn insert_ingress(&mut self, action: ActionIndex, value: IngressValue #arguments) -> Result<runtime::storage::PayloadHandle, (runtime::error::ExecutionError, IngressValue #arguments)> {
                #action_body
            }
            #[allow(unreachable_patterns)]
            fn insert_route(&mut self, route: RouteIndex, value: IngressValue #arguments) -> Result<runtime::storage::PayloadHandle, (runtime::error::ExecutionError, IngressValue #arguments)> {
                #route_body
            }
        }
        #inputs
    }
}

/// Generate a typed submission method for the selected deployment endpoint.
pub(super) fn submit_method(
    image: &OwnedEnclaveImage,
    exports: &BTreeMap<ImplementationId, PayloadExports>,
    path: &TokenStream,
    endpoint: &syn::Ident,
    action: ActionIndex,
    binding: BindingSlotIndex,
) -> TokenStream {
    let rt = quote!(::boomerang_runtime);
    let ty = local_path(image, exports, binding);
    let binding = image
        .required_bindings()
        .get(binding)
        .expect("checked input binding");
    let NativeInput {
        index,
        variant,
        method,
        ty,
    } = NativeInput::new(action, binding, ty);
    let ty = if exports[binding.implementation()].authored.is_some() {
        quote!(#path::#ty)
    } else {
        ty
    };
    let doc = format!(
        "Submits physical action `{}/{}` through its compiler-selected platform endpoint.",
        binding.component(),
        binding.symbol()
    );
    quote! {
        #[doc = #doc]
        /// Rejection returns the original value. Acceptance follows the platform's bounded input contract.
        #[allow(non_snake_case)]
        pub fn #method(&mut self, value: #ty) -> Result<(), #rt::execution::input::InputRejection<#ty>> {
            #rt::execution::input::InputEndpoint::submit(&mut self.#endpoint, #path::#index, #path::IngressValue::#variant(value)).map_err(|rejected| {
                let #path::IngressValue::#variant(value) = rejected.value else { unreachable!("transport preserves rejected input variant") };
                #rt::execution::input::InputRejection { cause: rejected.cause, value }
            })
        }
    }
}
