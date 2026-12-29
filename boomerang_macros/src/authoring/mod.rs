//! Independent derives and one shared expansion for both reaction attributes.

mod check;
mod methods;
mod path;
mod syntax;
mod validate;
use attribute_derive::FromAttr;

use proc_macro2::{Span, TokenStream};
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

/// Derive resource traversal and field selection for a named struct.
pub(super) fn resources(item: DeriveInput, interface: bool) -> Result<TokenStream> {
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
    let parent = format_ident!("{}ParentPorts", name);
    let children = format_ident!("{}Children", name);
    let columns = format_ident!("{}Columns", name);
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
    let projection = if interface {
        quote! {
            #[doc(hidden)]
            #vis struct #parent #imp #clause {
                #(#visibility #ids: <#types as #topology::ParentField>::Handle,)*
            }
            impl #imp #topology::ParentField for #name #ty #bounds {
                type Handle=#parent #ty;
                fn parent(ports:&#api::builder::compiler::ComponentPorts,prefix:&str)->::core::result::Result<Self::Handle,#error>{
                    Ok(#parent {
                        #(#ids: <#types as #topology::ParentField>::parent(
                            ports, &#topology::field(prefix, stringify!(#ids))
                        )?,)*
                    })
                }
            }
            #[doc(hidden)]
            #vis struct #columns #col_imp #col_bounds {
                #(#visibility #ids: <__Width as #topology::Width>::Column<<#types as #topology::PortField>::Handle>,)*
                __width: ::core::marker::PhantomData<__Width>,
            }
            impl #imp #topology::Columns for #name #ty #bounds {
                type Fields<__W:#topology::Width>=#columns #col_args;
                fn columns<__W:#topology::Width>(members:&[&#api::builder::compiler::ComponentPorts])->::core::result::Result<Self::Fields<__W>,#error>{
                    Ok(#columns {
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
        // A concrete field can select an opaque fallback. Stable Rust does not
        // permit a generic type parameter in this const expression.
        let views: Vec<_> = types
            .iter()
            .map(|field| {
                if item.generics.params.is_empty() {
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
                #(#visibility #ids:<#views as #topology::ChildField>::View,)*
            }
            impl #imp #topology::ChildField for #name #ty #bounds {
                type View=#children #ty;
                fn children(tree:&#topology::Directory,path:&str,prefix:&str)->::core::result::Result<Self::View,#error>{
                    Ok(#children {
                        #(#ids: <#views as #topology::ChildField>::children(
                            tree, path, &#topology::field(prefix, stringify!(#ids))
                        )?,)*
                    })
                }
            }
        }
    };
    let handles=interface.then(||{
        let vis=item.vis;
        let bundle=format_ident!("{}Handles",name);
        let clause=&item.generics.where_clause;
        quote!{#api::__builder_items!{
            #[doc(hidden)]
            #vis struct #bundle #imp #clause{
                #(#visibility #ids:<#types as #api::topology::PortField>::Handle,)*
            }
            impl #imp #api::topology::InterfacePorts for #name #ty #bounds{
                type Ports=#bundle #ty;
                fn ports(ports:&#api::builder::compiler::ComponentPorts)->::core::result::Result<Self::Ports,#api::builder::compiler::DeclarationError>{
                    <Self as #api::topology::PortField>::bind(ports,"")
                }
            }
            impl #imp #api::topology::PortField for #name #ty #bounds{
                type Handle=#bundle #ty;
                fn bind(ports:&#api::builder::compiler::ComponentPorts,prefix:&str)->::core::result::Result<Self::Handle,#api::builder::compiler::DeclarationError>{
                    Ok(#bundle{#(#ids:<#types as #api::topology::PortField>::bind_field(ports,prefix,stringify!(#ids))?,)*})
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
            #api::__builder_items!{#wiring}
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
pub(super) fn reactor(item: DeriveInput) -> Result<TokenStream> {
    let api = api()?;
    let defaults = field_defaults(&item)?;
    let name = item.ident;
    let syntax::ReactorOptions {
        interface,
        resources,
        config,
    } = syntax::ReactorOptions::from_attributes(&item.attrs)?;
    let unit = || parse_quote!(());
    let interface = interface.unwrap_or_else(unit);
    let resources = resources.unwrap_or_else(unit);
    let config = config.unwrap_or_else(unit);
    let (imp, ty, bounds) = item.generics.split_for_impl();
    Ok(quote! {
        #defaults
        impl #imp #api::Reactor for #name #ty #bounds {
            type Interface = #interface;
            type Resources = #resources;
            type Config = #config;

            fn configure(_: &Self::Config) -> ::core::result::Result<Self::Resources, #api::Error> {
                ::core::result::Result::Ok(::core::default::Default::default())
            }
        }
    })
}
