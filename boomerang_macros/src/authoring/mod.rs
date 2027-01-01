//! Independent derives and one shared expansion for both reaction attributes.

mod check;
mod composite;
mod methods;
mod path;
mod syntax;
mod validate;
use attribute_derive::FromAttr;

use proc_macro2::{Span, TokenStream, TokenTree};
use proc_macro_crate::{crate_name, FoundCrate};
use quote::{format_ident, quote};
use syn::{parse_quote, Attribute, Data, DeriveInput, Error, Fields, Path, Result};

pub(super) use methods::{expand, Output};

/// Resolve the facade path even when the caller renames the dependency.
pub(super) fn api() -> Result<TokenStream> {
    match crate_name("boomerang") {
        Ok(FoundCrate::Itself) => Ok(quote!(::boomerang)),
        Ok(FoundCrate::Name(name)) => {
            let name = format_ident!("{name}");
            Ok(quote!(::#name))
        }
        Err(error) => Err(Error::new(Span::call_site(), error)),
    }
}

/// Remove a single matching attribute and reject duplicates.
fn take(attrs: &mut Vec<Attribute>, key: &str) -> Result<Option<Attribute>> {
    let Some(index) = attrs.iter().position(|attr| attr.path().is_ident(key)) else {
        return Ok(None);
    };
    let attr = attrs.remove(index);
    if let Some(duplicate) = attrs.iter().find(|attr| attr.path().is_ident(key)) {
        return Err(Error::new_spanned(duplicate, format!("duplicate #[{key}]")));
    }
    Ok(Some(attr))
}

/// Generate a constructor only when a field opts into expression defaults.
fn field_defaults(item: &DeriveInput) -> Result<TokenStream> {
    let Data::Struct(data) = &item.data else {
        return Ok(TokenStream::new());
    };
    if !data
        .fields
        .iter()
        .any(|f| f.attrs.iter().any(|a| a.path().is_ident("default")))
    {
        return Ok(TokenStream::new());
    }
    let name = &item.ident;
    let mut generics = item.generics.clone();
    let mut initializers = Vec::new();
    for (member, field) in data.fields.members().zip(&data.fields) {
        let value = if let Some(attr) = take(&mut field.attrs.clone(), "default")? {
            let expr = attr.parse_args::<syn::Expr>()?;
            quote!(#expr)
        } else {
            let ty = &field.ty;
            generics
                .make_where_clause()
                .predicates
                .push(parse_quote!(#ty: ::core::default::Default));
            quote!(::core::default::Default::default())
        };
        initializers.push(quote!(#member: #value));
    }
    let (imp, ty, bounds) = generics.split_for_impl();
    Ok(quote! {
        impl #imp ::core::default::Default for #name #ty #bounds {
            fn default() -> Self { Self { #(#initializers,)* } }
        }
    })
}

/// A const projection cannot reference a generic parameter on stable Rust.
/// Check each field separately, including array lengths and nested type arguments.
fn mentions_parameter(tokens: TokenStream, generics: &syn::Generics) -> bool {
    tokens.into_iter().any(|token| match token {
        TokenTree::Group(group) => mentions_parameter(group.stream(), generics),
        TokenTree::Ident(id) => {
            id == "Self"
                || generics.params.iter().any(|param| match param {
                    syn::GenericParam::Type(p) => id == p.ident,
                    syn::GenericParam::Const(p) => id == p.ident,
                    syn::GenericParam::Lifetime(p) => id == p.lifetime.ident,
                })
        }
        _ => false,
    })
}

/// Derive resource traversal and field selection for a named struct.
pub(super) fn resources(item: DeriveInput, interface: bool) -> Result<TokenStream> {
    resource_impl(item, interface, None)
}

/// Inline resources can inherit generic parameters used only by the parent.
fn resource_impl(
    item: DeriveInput,
    interface: bool,
    marker: Option<&composite::Marker>,
) -> Result<TokenStream> {
    let api = api()?;
    let defaults = if interface {
        TokenStream::new()
    } else {
        field_defaults(&item)?
    };
    let name = item.ident;
    let Data::Struct(data) = item.data else {
        return Err(Error::new_spanned(name, "expected a resource struct"));
    };
    let Fields::Named(fields) = data.fields else {
        return Err(Error::new_spanned(name, "expected named resource fields"));
    };
    let mut visits = Vec::new();
    let mut ids = Vec::new();
    let mut visibility = Vec::new();
    let mut docs = Vec::new();
    let mut types = Vec::new();
    let mut checks = vec![check::candidates(&api, &name, &item.generics, &fields)];
    for mut field in fields.named {
        let id = field.ident.expect("named field");
        checks.push(check::field(&api, &name, &item.generics, &id, &field.ty));
        let ty = &field.ty;
        {
            let key = path::key(&api, &id);
            let (_, args, _) = item.generics.split_for_impl();
            let mut projection = item.generics.clone();
            projection.params.push(parse_quote!(__Field));
            projection
                .make_where_clause()
                .predicates
                .push(parse_quote!(#ty: #api::check::FieldType<Concrete = __Field>));
            let (imp, _, bounds) = projection.split_for_impl();
            checks.push(quote! {
                impl #imp #api::check::Field<#key> for #name #args #bounds {
                    type Resource = __Field;
                }
            });
        }
        // Preserve field documentation on the handles that authors use in connections.
        let comments = field.attrs.iter().filter(|a| a.path().is_ident("doc"));
        docs.push(quote!(#(#comments)*));
        types.push(ty.clone());
        ids.push(id.clone());
        visibility.push(field.vis);
        let visit = quote! {
            visitor.enter(stringify!(#id));
            <#ty as #api::Resource>::visit(&self.#id, visitor);
            visitor.exit();
        };
        visits.push(if let Some(attr) = take(&mut field.attrs, "mode")? {
            let mode = attr.parse_args::<Path>()?;
            quote! {
                visitor.mode(::core::option::Option::Some(#api::ModeScope::new(#mode)));
                #visit
                visitor.mode(::core::option::Option::None);
            }
        } else {
            visit
        });
    }
    let (imp, ty, bounds) = item.generics.split_for_impl();
    let vis = &item.vis;
    let clause = &item.generics.where_clause;
    let topology = quote!(#api::topology);
    let error = quote!(#api::builder::compiler::DeclarationError);
    let parent = format_ident!("{}ParentPorts", name, span = Span::call_site());
    let children = format_ident!("{}Children", name, span = Span::call_site());
    let columns = format_ident!("{}Columns", name, span = Span::call_site());
    let mut column_generics = item.generics.clone();
    column_generics
        .params
        .push(parse_quote!(__Width: #topology::Width));
    let (col_imp, _, col_bounds) = column_generics.split_for_impl();
    let mut column_args = item.generics.clone();
    column_args.params.push(parse_quote!(__W));
    let (_, col_args, _) = column_args.split_for_impl();
    // Handwritten resources keep their default behavior without new projection bounds.
    let wiring = if interface {
        quote! {
            fn wiring<__R:#api::Reactor<Interface=Self>>() -> ::core::option::Option<#topology::Wiring> {
                <<__R as #api::Reactor>::Resources as #api::Resource>::child_wiring::<__R>()
            }
        }
    } else {
        quote! {
            fn child_wiring<__R:#api::Reactor<Resources=Self>>() -> ::core::option::Option<#topology::Wiring>
            where __R::Interface:#topology::ParentField {
                Some(#topology::wire::<__R>)
            }
        }
    };
    let marker_field = marker.map(|m| &m.field);
    let marker_value = marker.map(|m| &m.value);
    let projection = if interface {
        quote! {
            #[doc(hidden)]
            #vis struct #parent #imp #clause {
                #marker_field
                #(#docs #visibility #ids: <#types as #topology::ParentField>::Handle,)*
            }
            impl #imp #topology::ParentField for #name #ty #bounds {
                type Handle=#parent #ty;
                fn parent(ports:&#api::builder::compiler::ComponentPorts,prefix:&str)->::core::result::Result<Self::Handle,#error>{
                    Ok(#parent {
                        #marker_value
                        #(#ids: <#types as #topology::ParentField>::parent(
                            ports, &#topology::field(prefix, stringify!(#ids))
                        )?,)*
                    })
                }
            }
            #[doc(hidden)]
            #vis struct #columns #col_imp #col_bounds {
                #marker_field
                #(#docs #visibility #ids: <__Width as #topology::Width>::Column<<#types as #topology::PortField>::Handle>,)*
                __width: ::core::marker::PhantomData<__Width>,
            }
            impl #imp #topology::Columns for #name #ty #bounds {
                type Fields<__W:#topology::Width>=#columns #col_args;
                fn columns<__W:#topology::Width>(members:&[&#api::builder::compiler::ComponentPorts])->::core::result::Result<Self::Fields<__W>,#error>{
                    Ok(#columns {
                        #marker_value
                        #(#ids: __W::column(
                            members.iter()
                                .map(|ports| <#types as #topology::PortField>::bind(ports, stringify!(#ids)))
                                .collect::<::core::result::Result<_, _>>()?
                        )?,)*
                        __width: ::core::marker::PhantomData
                    })
                }
            }
        }
    } else {
        // Concrete fields can select the opaque fallback even in a generic group.
        let views: Vec<_> = types
            .iter()
            .map(|field| {
                if item.generics.params.is_empty()
                    || !mentions_parameter(quote!(#field), &item.generics)
                {
                    quote! {
                        #topology::Projection<#field, {
                            use #topology::Opaque as _;
                            #topology::Projection::<#field>::PROJECT
                        }>
                    }
                } else {
                    quote!(#field)
                }
            })
            .collect();
        quote! {
            #[doc(hidden)]
            #vis struct #children #imp #clause {
                #marker_field
                #(#docs #visibility #ids:<#views as #topology::ChildField>::View,)*
            }
            impl #imp #topology::ChildField for #name #ty #bounds {
                type View=#children #ty;
                fn children(tree:&#topology::Directory,path:&str,prefix:&str)->::core::result::Result<Self::View,#error>{
                    Ok(#children {
                        #marker_value
                        #(#ids: <#views as #topology::ChildField>::children(
                            tree, path, &#topology::field(prefix, stringify!(#ids))
                        )?,)*
                    })
                }
            }
        }
    };
    let mut contract = None;
    let mut version = None;
    for attr in item
        .attrs
        .iter()
        .filter(|attr| interface && attr.path().is_ident("interface"))
    {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("contract") && contract.is_none() {
                contract = Some(meta.value()?.parse::<syn::LitStr>()?);
            } else if meta.path.is_ident("contract_version") && version.is_none() {
                version = Some(meta.value()?.parse::<syn::LitInt>()?);
            } else {
                return Err(meta.error("expected one contract and one contract_version"));
            }
            Ok(())
        })?;
    }
    let identity = match (contract, version) {
        (Some(key), Some(version)) => quote! {
            fn interface_contract() -> ::core::option::Option<(&'static str,u64)>{
                ::core::option::Option::Some((#key,#version))
            }
        },
        (None, None) => TokenStream::new(),
        _ => {
            return Err(Error::new_spanned(
                &name,
                "specify contract and contract_version together",
            ))
        }
    };
    let handles=interface.then(||{
        let vis=item.vis;
        let bundle=format_ident!("{}Handles",name, span = Span::call_site());
        let clause=&item.generics.where_clause;
        quote!{#api::__builder_items!{
            #[doc(hidden)]
            #vis struct #bundle #imp #clause{
                #marker_field
                #(#docs #visibility #ids:<#types as #api::topology::PortField>::Handle,)*
            }
            impl #imp #api::topology::InterfacePorts for #name #ty #bounds{
                type Ports=#bundle #ty;
                fn ports(ports:&#api::builder::compiler::ComponentPorts)->::core::result::Result<Self::Ports,#api::builder::compiler::DeclarationError>{
                    <Self as #api::topology::PortField>::bind(ports,"")
                }
            }
            impl #imp #api::topology::PortField for #name #ty #bounds{
                type Handle=#bundle #ty;
                fn declare(prefix:&str, fields:&mut #api::topology::InterfaceFields, lookup:#api::topology::SchemaLookup)->::core::result::Result<(),#api::builder::compiler::DeclarationError>{
                    #(<#types as #api::topology::PortField>::declare(&#topology::field(prefix,stringify!(#ids)),fields,lookup)?;)*
                    Ok(())
                }
                fn bind(ports:&#api::builder::compiler::ComponentPorts,prefix:&str)->::core::result::Result<Self::Handle,#api::builder::compiler::DeclarationError>{
                    Ok(#bundle{
                        #marker_value
                        #(#ids:<#types as #api::topology::PortField>::bind_field(ports,prefix,stringify!(#ids))?,)*
                    })
                }
            }
        }}
    });
    Ok(quote! {
        #defaults
        #api::__builder_items!{#projection}
        #handles
        #(#checks)*
        impl #imp #api::Resource for #name #ty #bounds {
            #api::__builder_items!{#identity #wiring}
            #api::__persistent_items! {
                fn capability(id: ::core::any::TypeId)->::core::option::Option<#api::PortCapability>{
                    #(if let ::core::option::Option::Some(capability)=<#types as #api::Resource>::capability(id){return ::core::option::Option::Some(capability);})*
                    ::core::option::Option::None
                }
            }
            fn payload_key(id: ::core::any::TypeId)->::core::option::Option<&'static str>{
                #(if let ::core::option::Option::Some(key)=<#types as #api::Resource>::payload_key(id){return ::core::option::Option::Some(key);})*
                ::core::option::Option::None
            }
            fn visit(&self, visitor: &mut dyn #api::Visitor) {
                #(#visits)*
            }
        }
    })
}

/// Generate the reactor declaration from its interface, resources and configuration.
pub(super) fn reactor(mut item: DeriveInput) -> Result<TokenStream> {
    let api = api()?;
    let defaults = field_defaults(&item)?;
    let syntax::ReactorOptions {
        interface,
        resources,
        config,
    } = syntax::ReactorOptions::from_attributes(&item.attrs)?;
    let unit = || parse_quote!(());
    let (interface, ports) = composite::interface(&mut item, interface)?;
    let composite::Group {
        declaration,
        resource_type,
        initializer,
        parameter,
    } = composite::group(&api, &mut item, resources)?;
    let connections = composite::connections(&api, &mut item.attrs, &interface, &resource_type)?;
    let name = &item.ident;
    let config = config.unwrap_or_else(unit);
    let (imp, ty, bounds) = item.generics.split_for_impl();
    let implementation = quote! {
        impl #imp #api::Reactor for #name #ty #bounds {
            type Interface = #interface;
            type Resources = #resource_type;
            type Config = #config;

            fn configure(#parameter: &Self::Config) -> ::core::result::Result<Self::Resources, #api::Error> {
                ::core::result::Result::Ok(#initializer)
            }

            #connections
        }
    };
    if ports.is_empty() && declaration.is_empty() {
        return Ok(quote! { #defaults #implementation });
    }
    // Keep generated resource and projection names local to this declaration.
    Ok(quote! { #defaults const _: () = { #ports #declaration #implementation }; })
}
