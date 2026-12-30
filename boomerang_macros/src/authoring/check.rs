//! Emit type obligations at the user-written parameter or selector.
use super::{
    path,
    syntax::{Binding, Parameter, Reaction},
};
use proc_macro2::TokenStream;
use quote::{quote, quote_spanned};
use syn::{spanned::Spanned, Generics, Ident, Type};

/// Combine field candidates into a type that Rust uses for resource inference.
pub fn candidates(
    api: &TokenStream,
    owner: &Ident,
    generics: &Generics,
    fields: &syn::FieldsNamed,
) -> TokenStream {
    let (_, args, _) = generics.split_for_impl();
    let mut g = generics.clone();
    g.params
        .push(syn::parse_quote!(__Access:#api::check::Access));
    let mut tree = quote!(#api::check::Missing);
    for (n, field) in fields.named.iter().enumerate() {
        let ty = &field.ty;
        let candidate = quote::format_ident!("__Candidate{n}");
        g.params.push(syn::parse_quote!(#candidate));
        g.make_where_clause()
            .predicates
            .push(syn::parse_quote!(#ty:#api::check::Candidates<__Access,#candidate>));
        tree = quote!((#tree,#candidate));
    }
    let (imp, _, bounds) = g.split_for_impl();
    quote!(impl #imp #api::check::Candidates<__Access,#tree> for #owner #args #bounds {})
}
/// Delegate a named selector to the matching field type.
pub fn field(
    api: &TokenStream,
    owner: &Ident,
    generics: &Generics,
    id: &Ident,
    ty: &Type,
) -> TokenStream {
    let key = path::key(api, id);
    let (_, args, _) = generics.split_for_impl();
    let mut g = generics.clone();
    for name in ["__Access", "__Route", "__Value"] {
        g.params
            .push(syn::GenericParam::Type(syn::TypeParam::from(Ident::new(
                name,
                proc_macro2::Span::call_site(),
            ))));
    }
    g.params.push(syn::parse_quote!(__Tail));
    g.make_where_clause()
        .predicates
        .push(syn::parse_quote!(#ty:#api::check::Select<__Access,__Tail,__Route,__Value>));
    let (exp, _, where_clause) = g.split_for_impl();
    quote! {
        impl #exp #api::check::Select<__Access,#api::check::Named<#key,__Tail>,__Route,__Value> for #owner #args #where_clause {}
    }
}
// A stable proc macro span often covers only the first token. Prefer the
// written type identifier over the leading reference or crate qualifier.
/// Locate the final type identifier for a parameter diagnostic.
fn parameter_span(ty: &Type) -> proc_macro2::Span {
    match ty {
        Type::Reference(reference) => parameter_span(&reference.elem),
        Type::Path(path) => path
            .path
            .segments
            .last()
            .map_or_else(|| ty.span(), |segment| segment.ident.span()),
        _ => ty.span(),
    }
}

/// Emit compile-time checks for reaction triggers, modes and parameter bindings.
pub fn reaction(api: &TokenStream, r: &Reaction) -> TokenStream {
    let mut checks = Vec::new();
    // Keep the diagnostic on the selected resource. Do not assign its span to
    // the check module or function names, which editors also use for hover.
    let resource = quote!(#api::check::resource);
    let trigger = quote!(#api::check::Trigger);
    let limit = quote!(#api::check::Limit);
    let bind = quote!(#api::check::bind);
    let check_mode = |m: &syn::Path| quote!(#api::check::mode::<Self::Declaration,_,_>(#m););
    if let Some(m) = &r.mode {
        checks.push(check_mode(m));
    }
    if !r.handler
        && r.triggers.is_empty()
        && !r
            .params
            .iter()
            .any(|p| matches!(p.binding, Binding::Trigger(_)))
    {
        let missing = quote!(#api::check::Missing);
        let mut sources = quote_spanned!(r.id.span()=> (#missing, #missing));
        for Parameter { ty, binding, .. } in &r.params {
            let source = match binding {
                Binding::Read(_) => quote!(#api::check::One<#api::check::Read>),
                _ => quote!(<<#ty as #api::Param>::Access as #api::check::Activation>::Source),
            };
            sources = quote_spanned!(r.id.span()=>(#sources,#source));
        }
        let activation = quote!(#api::check::activation);
        checks.push(quote_spanned!(r.id.span()=>#activation::<#sources>();));
    }
    for path in &r.triggers {
        if matches!(path.to_string().as_str(), "startup" | "shutdown")
            || r.mode.is_some() && path.to_string() == "reset"
        {
            continue;
        }
        let key = path.selector(api);
        checks
            .push(quote_spanned!(path.span()=>#resource::<Self::Declaration,#trigger,#key,_,_>();));
    }
    if let Some(deadline) = &r.deadline {
        let key = deadline.limit.selector(api);
        checks.push(quote_spanned!(deadline.limit.span()=>#resource::<Self::Declaration,#limit,#key,_,_>();));
    }
    for Parameter { ty, binding, .. } in &r.params {
        let access = quote!(<#ty as #api::Param>::Access);
        let (path, kind) = match binding {
            Binding::Infer => {
                let infer = quote!(#api::check::infer);
                let owner = quote!(Self::Declaration);
                checks.push(quote_spanned!(parameter_span(ty)=>#infer::<#owner,#ty,_,_>();));
                continue;
            }
            Binding::Trigger(p) | Binding::Read(p) => (p, quote!(check_read)),
            Binding::Write(p) => (p, quote!(check_write)),
            Binding::Schedule(p) => (p, quote!(check_schedule)),
            Binding::Reset(m) | Binding::History(m) => {
                checks.push(check_mode(m));
                let transition = quote!(#api::check::check_transition);
                checks.push(quote_spanned!(parameter_span(ty)=>#transition::<#access>();));
                continue;
            }
        };
        let key = path.selector(api);
        let check = quote!(#api::check::#kind);
        checks.push(quote_spanned!(path.span()=>#check::<#access>(); #bind::<Self::Declaration,#ty,#key,_,_>();));
    }
    quote!(#(#checks)*)
}
