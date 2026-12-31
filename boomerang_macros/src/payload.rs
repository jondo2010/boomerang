//! Concrete payload identities and opt-in persistent bindings.
use quote::quote;
use syn::{DeriveInput, LitStr, Result};

/// Generic families require separate keys for each concrete specialization.
pub(super) fn derive(input: DeriveInput) -> Result<proc_macro2::TokenStream> {
    if !input.generics.params.is_empty() {
        return Err(syn::Error::new_spanned(input.generics, "use concrete wrappers or manual PortPayload implementations with distinct keys per specialization"));
    }
    let api = super::authoring::api()?;
    let name = input.ident;
    let mut key = None;
    let mut persistent = false;
    for attr in input.attrs.iter().filter(|a| a.path().is_ident("payload")) {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("key") && key.is_none() {
                key = Some(meta.value()?.parse::<LitStr>()?);
            } else if meta.path.is_ident("persistent") && !persistent {
                persistent = true;
            } else {
                return Err(meta.error("expected a unique key or persistent flag"));
            }
            Ok(())
        })?;
    }
    let value = key.map_or_else(
        || {
            quote!(#api::SchemaKey::derived(
                ::core::env!("CARGO_PKG_NAME"),
                ::core::concat!(::core::module_path!(), "::", ::core::stringify!(#name), "/v1")
            ))
        },
        |key| quote!(#api::SchemaKey::new(#key)),
    );
    let hook = persistent.then(|| {
        quote! {
            #api::__persistent_items! { fn persistence() -> ::core::option::Option<#api::PayloadCodec> {
                ::core::option::Option::Some(#api::PayloadCodec::of::<Self>())
            } }
        }
    });
    let marker = persistent
        .then(|| quote!(#api::__persistent_items! { impl #api::PersistentPayload for #name {} }));
    Ok(quote! {
        impl #api::PortPayload for #name {
            const KEY: #api::SchemaKey = #value;
            #hook
        }
        #marker
    })
}
