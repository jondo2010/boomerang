//! Concrete action and port values and routed lease ownership.
use super::{source_pool_field, RenderContext};
use boomerang_runtime_types::image::RouteDirection;
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use std::collections::BTreeSet;

/// Generated concrete payload types and their ownership conversions.
pub(super) struct Payloads {
    /// Payload variants and any lease pool declarations.
    pub definitions: TokenStream,
    /// Conversion method for routed staged payloads.
    pub own: Option<TokenStream>,
    /// Conversion expression passed to the callback result adapter.
    pub convert: TokenStream,
    /// Whether the binding owns outbound lease pools.
    pub outbound: bool,
    /// Number of stored payload variants.
    pub variant_count: usize,
}

/// Renders concrete variants for ports and typed actions.
pub(super) fn render(context: &RenderContext<'_>) -> Payloads {
    let RenderContext {
        image,
        routed_ports,
        routed,
        parameters,
        type_arguments,
        payloads,
        ..
    } = context;
    let outbound_ports = image
        .routes()
        .values()
        .filter(|route| route.direction() == RouteDirection::Outbound)
        .map(|route| route.local_port())
        .collect::<BTreeSet<_>>();
    let mut variants = Vec::new();
    let mut stored_variants = Vec::new();
    let mut conversions = Vec::new();
    let mut lease_fields = Vec::new();
    let mut create_pools = Vec::new();
    for (key, row) in image.ports().iter() {
        let variant = format_ident!("P{}", key.as_u32());
        let ty = context.path(row.binding());
        variants.push(quote!(#[doc = "Concrete canonical port value."] #variant(#ty)));
        if routed_ports.contains(&key) {
            stored_variants.push(
                quote!(#[doc = "Shared immutable routed port value."] #variant(L::Lease<#ty>)),
            );
            if outbound_ports.contains(&key) {
                let field = source_pool_field(image, key);
                let binding = image
                    .required_bindings()
                    .get(row.binding())
                    .expect("checked routed port");
                let doc = format!("Platform-created backing for source port `{}/{}`. Capacity follows the selected lease storage policy.", binding.component(), binding.symbol());
                create_pools.push(quote!(#field: L::create_pool::<#ty>(epoch)?));
                lease_fields.push(quote!(#[doc = #doc] pub #field: L::Pool<#ty>));
                conversions.push(quote!(StagedPayload::#variant(value) => L::insert(&leases.#field, value).map(Payload::#variant).map_err(|(error, value)| (error, StagedPayload::#variant(value)))));
            } else {
                conversions.push(quote!(value @ StagedPayload::#variant(_) => Err((runtime::error::ExecutionError::Invocation, value))));
            }
        } else {
            stored_variants.push(quote!(#[doc = "Concrete local port value."] #variant(#ty)));
            conversions
                .push(quote!(StagedPayload::#variant(value) => Ok(Payload::#variant(value))));
        }
    }
    for (key, row) in image.actions().iter() {
        if let Some(binding) = row.binding() {
            let variant = format_ident!("A{}", key.as_u32());
            let ty = context.path(binding);
            variants.push(quote!(#[doc = "Concrete standard action value."] #variant(#ty)));
            stored_variants.push(quote!(#[doc = "Concrete standard action value."] #variant(#ty)));
            conversions
                .push(quote!(StagedPayload::#variant(value) => Ok(Payload::#variant(value))));
        }
    }
    let outbound = !lease_fields.is_empty();
    let pools = outbound.then(|| {
        quote! {
            /// Platform-created immutable value backing for this Enclave's source ports.
            /// Resource construction creates these pools before any authored state factory executes.
            /// Whole-Enclave registration creates this owner automatically through the selected `LeasePoolFactory` policy.
            /// Explicit platform assembly supplies each field using its documented authored component and port paths.
            #[allow(non_snake_case)]
            pub struct LeasePools<L: runtime::storage::LeaseStorage> { #(#lease_fields,)* }
            impl<L: runtime::storage::LeasePoolFactory> LeasePools<L> {
                /// Allocate one bounded pool per distinct outbound port before initialization.
                pub fn prepare(epoch: runtime::time::ExecutionEpoch) -> Result<Self, runtime::error::ExecutionError> {
                    Ok(Self { #(#create_pools,)* })
                }
            }
        }
    });
    let lease_types = routed.then(|| {
        quote! {
            #pools
            /// Callback-local values before insertion into shared route backing.
            pub enum StagedPayload { #(#variants,)* }
        }
    });
    let payload_variants = if *routed { &stored_variants } else { &variants };
    let lease_borrow = outbound.then(|| quote!(, leases: &LeasePools<L>));
    let borrow_leases = outbound.then(|| quote!(, &self.leases));
    let own = routed.then(|| {
        quote! {
            fn own(value: StagedPayload #lease_borrow) -> Result<Payload<L>, (runtime::error::ExecutionError, StagedPayload)> {
                match value { #(#conversions,)* }
            }
        }
    });
    let convert = if *routed {
        quote!(|value| Self::own(value #borrow_leases))
    } else {
        quote!(Ok)
    };

    let definitions = quote! {
        /// Destination-specific variants preserve ownership when Rust payload aliases are equal.
        pub enum Payload #parameters { #(#payload_variants,)* }
        #lease_types
        /// Fixed concrete payload slots and their generation metadata.
        type Pool #type_arguments = runtime::execution::driver::CallbackPool<Payload #type_arguments, #payloads>;

    };
    Payloads {
        definitions,
        own,
        convert,
        outbound,
        variant_count: variants.len(),
    }
}
