//! Inline interface and private resource declarations and builder-only wiring for Reactor.
use super::take;
use proc_macro2::TokenStream;
use quote::{format_ident, quote, quote_spanned};
use syn::{
    parse::{Parse, ParseStream},
    punctuated::Punctuated,
    Attribute, DeriveInput, Error, Expr, Ident, Result, Token, Type,
};

/// A named resource with an optional initializer or child configuration.
struct Entry {
    /// Documentation for the generated field and its handles.
    docs: Vec<Attribute>,
    /// Field name in the resource tree.
    name: Ident,
    /// Resource type or child declaration.
    ty: Type,
    /// Explicit initializer, evaluated once per parent.
    value: Option<Expr>,
}

impl Parse for Entry {
    fn parse(input: ParseStream) -> Result<Self> {
        let docs = input.call(Attribute::parse_outer)?;
        for attr in &docs {
            if !attr.path().is_ident("doc") {
                return Err(Error::new_spanned(attr, "expected a documentation comment"));
            }
        }
        let name = input.parse()?;
        input.parse::<Token![:]>()?;
        let ty = input.parse()?;
        let value = if input.peek(Token![=]) {
            input.parse::<Token![=]>()?;
            Some(input.parse()?)
        } else {
            None
        };
        Ok(Self {
            docs,
            name,
            ty,
            value,
        })
    }
}

/// Read one comma-separated attribute, including an optional trailing comma.
fn list<T: Parse>(attrs: &mut Vec<Attribute>, key: &str) -> Result<Vec<T>> {
    let Some(attr) = take(attrs, key)? else {
        return Ok(Vec::new());
    };
    let entries = attr.parse_args_with(Punctuated::<T, Token![,]>::parse_terminated)?;
    if entries.is_empty() {
        return Err(Error::new_spanned(attr, "expected at least one entry"));
    }
    Ok(entries.into_iter().collect())
}

/// Track all parent parameters without exposing a field to resource traversal or inference.
pub(super) struct Marker {
    /// Extra field for the resource struct and its builder projection.
    pub field: TokenStream,
    /// Zero-sized value used by both constructors.
    pub value: TokenStream,
}

/// Keep generic parameters even when only the reactor state uses them.
fn marker(item: &DeriveInput, names: &std::collections::HashSet<&Ident>) -> Option<Marker> {
    let owner = &item.ident;
    let (_, ty, _) = item.generics.split_for_impl();
    (!item.generics.params.is_empty()).then(|| {
        let mut key = format_ident!("__owner");
        while names.contains(&key) {
            key = format_ident!("{}_", key);
        }
        Marker {
            field: quote!(#key: ::core::marker::PhantomData<fn() -> #owner #ty>,),
            value: quote!(#key: ::core::marker::PhantomData,),
        }
    })
}

/// Build the same typed projections as a named interface.
pub(super) fn interface(
    item: &mut DeriveInput,
    explicit: Option<Type>,
) -> Result<(Type, TokenStream)> {
    let ports = list::<Entry>(&mut item.attrs, "interface")?;
    if ports.is_empty() {
        return Ok((explicit.unwrap_or_else(|| syn::parse_quote!(())), quote!()));
    }
    if let Some(ty) = explicit {
        return Err(Error::new_spanned(
            ty,
            "omit interface = ... when declaring inline ports",
        ));
    }
    let vis = &item.vis;
    let mut names = std::collections::HashSet::new();
    let mut fields = Vec::new();
    let mut projected = Vec::new();
    let mut values = Vec::new();
    for Entry {
        docs,
        name,
        ty,
        value,
    } in &ports
    {
        if !names.insert(name) {
            return Err(Error::new_spanned(name, "duplicate inline port name"));
        }
        if let Some(expr) = value {
            return Err(Error::new_spanned(
                expr,
                "omit the initializer for an inline port",
            ));
        }
        fields.push(quote!(#(#docs)* #vis #name: #ty));
        // Map editor hovers to the declared port only. Keep type spans for diagnostics.
        let mut name = name.clone();
        name.set_span(proc_macro2::Span::call_site());
        projected.push(quote!(#(#docs)* #vis #name: #ty));
        let default = if matches!(ty, Type::Array(_)) {
            quote!(::core::array::from_fn(|_| {
                ::core::default::Default::default()
            }))
        } else {
            quote!(::core::default::Default::default())
        };
        values.push(quote!(#name: #default));
    }
    let marker = marker(item, &names);
    let marker_field = marker.as_ref().map(|m| &m.field);
    let marker_value = marker.as_ref().map(|m| &m.value);
    let name = format_ident!(
        "__{}Interface",
        item.ident,
        span = proc_macro2::Span::call_site()
    );
    let (imp, ty, bounds) = item.generics.split_for_impl();
    let header = quote!(#vis struct #name #imp #bounds);
    let input = syn::parse2(quote!(#header { #(#projected,)* }))?;
    let implementation = super::resource_impl(input, true, marker.as_ref())?;
    Ok((
        syn::parse_quote!(#name #ty),
        quote! {
            #header { #marker_field #(#fields,)* }
            impl #imp ::core::default::Default for #name #ty #bounds {
                fn default() -> Self {
                    Self { #marker_value #(#values,)* }
                }
            }
            #implementation
        },
    ))
}

/// Parts of the resource type and its fallible construction.
pub(super) struct Group {
    /// The synthesized struct for inline fields.
    pub declaration: TokenStream,
    /// The associated resource type.
    pub resource_type: TokenStream,
    /// Expression for the body of configure.
    pub initializer: TokenStream,
    /// Expose the borrowed configuration only to inline expressions.
    pub parameter: TokenStream,
}

/// Lower child shorthand to ordinary resource fields and fallible constructors.
pub(super) fn group(
    api: &TokenStream,
    item: &mut DeriveInput,
    explicit: Option<Type>,
) -> Result<Group> {
    let children = list::<Entry>(&mut item.attrs, "children")?;
    let resources = list::<Entry>(&mut item.attrs, "resources")?;
    if children.is_empty() && resources.is_empty() {
        let ty = explicit.unwrap_or_else(|| syn::parse_quote!(()));
        return Ok(Group {
            declaration: quote!(),
            resource_type: quote!(#ty),
            initializer: quote!(::core::default::Default::default()),
            parameter: quote!(_),
        });
    }
    if let Some(ty) = explicit {
        return Err(Error::new_spanned(
            ty,
            "omit resources = ... when declaring inline children or resources",
        ));
    }

    let mut names = std::collections::HashSet::new();
    for entry in children.iter().chain(&resources) {
        if !names.insert(&entry.name) {
            return Err(Error::new_spanned(
                &entry.name,
                "duplicate inline resource name",
            ));
        }
    }
    let (imp, ty, bounds) = item.generics.split_for_impl();
    let marker = marker(item, &names);
    let mut fields = Vec::new();
    let mut values = Vec::new();
    for Entry {
        docs,
        name,
        ty,
        value,
    } in children
    {
        if let Type::Array(array) = ty {
            let element = array.elem;
            let width = array.len;
            let configs =
                value.map_or_else(|| quote_spanned!(name.span()=>[(); #width]), |v| quote!(#v));
            let doc = format!("Fixed child bank. Use `children.{name}[i]` for one member or `children.{name}` for the whole bank.");
            fields.push(quote!(#(#docs)* #[doc = #doc] #name: [#api::Child<#element>; #width]));
            values.push(quote!(#name: #api::Child::<#element>::__bank(#configs)?));
        } else {
            let config = value.map_or_else(|| quote_spanned!(name.span()=>()), |v| quote!(#v));
            let doc = format!("Direct child. Use `children.{name}` in connections and `{name}.port` in reaction selectors.");
            fields.push(quote!(#(#docs)* #[doc = #doc] #name: #api::Child<#ty>));
            values.push(quote!(#name: #api::Child::<#ty>::new(#config)?));
        }
    }
    for Entry {
        docs,
        name,
        ty,
        value,
    } in resources
    {
        let expr = value.map_or_else(
            || quote!(<#ty as ::core::default::Default>::default()),
            |v| quote!(#v),
        );
        let doc = format!(
            "Private resource. Use `{name}` in reaction attributes. \
             Declare ports that a parent connects to in the reactor interface."
        );
        fields.push(quote!(#(#docs)* #[doc = #doc] #name: #ty));
        values.push(quote!(#name: #expr));
    }
    let group = format_ident!(
        "__{}Resources",
        item.ident,
        span = proc_macro2::Span::call_site()
    );
    let vis = &item.vis;
    let group_fields = quote!(#vis struct #group #imp #bounds);
    let input = syn::parse2(quote!(#group_fields { #(#fields,)* }))?;
    let implementation = super::resource_impl(input, false, marker.as_ref())?;
    let marker_field = marker.as_ref().map(|m| &m.field);
    let marker_value = marker.as_ref().map(|m| &m.value);
    Ok(Group {
        declaration: quote! {
            #group_fields { #marker_field #(#fields,)* }
            #implementation
        },
        resource_type: quote!(#group #ty),
        initializer: quote!(#group { #marker_value #(#values,)* }),
        parameter: quote!(
            #[allow(unused_variables)]
            config
        ),
    })
}

/// Let Rust check the caller's connection expressions against the projected handles.
pub(super) fn connections(
    api: &TokenStream,
    attrs: &mut Vec<Attribute>,
    interface: &Type,
    resources: &TokenStream,
) -> Result<TokenStream> {
    let links = list::<Expr>(attrs, "connections")?;
    if links.is_empty() {
        return Ok(quote!());
    }
    Ok(quote! {
        #api::__builder_items! {
            fn connections(
                #[allow(unused_variables)] ports: &<#interface as #api::topology::ParentField>::Handle,
                #[allow(unused_variables)] children: &<#resources as #api::topology::ChildField>::View,
            ) -> impl ::core::iter::IntoIterator<Item = #api::topology::Connection> {
                [#(#links),*]
            }
        }
    })
}
