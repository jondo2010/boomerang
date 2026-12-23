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
fn api() -> Result<TokenStream> {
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

/// Derive resource traversal and field selection for a named struct.
pub(super) fn resources(item: DeriveInput, interface: bool) -> Result<TokenStream> {
    let api = api()?;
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
        #handles
        #(#checks)*
        impl #imp #api::Resource for #name #ty #bounds {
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
