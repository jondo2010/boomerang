//! Emit the two consumers from a single validated syntax model.
use super::{
    api,
    syntax::{Binding, Effect, OnMiss, Reaction},
    validate,
};
use proc_macro2::TokenStream;
use quote::quote;
use syn::{ItemImpl, Result, Type};
/// Select the consumer of the validated reaction methods.
pub(crate) enum Output {
    /// Emit callbacks for the target state type.
    Executable,
    /// Emit declaration metadata for the build host.
    Metadata,
}
/// Validate an inherent implementation and emit the requested reaction API.
pub(crate) fn expand(
    args: proc_macro::TokenStream,
    mut item: ItemImpl,
    output: Output,
) -> Result<TokenStream> {
    let api = api()?;
    let model = validate::analyze(&mut item)?;
    let state = &item.self_ty;
    // A target-only state need not exist in the build script. A second type
    // names the metadata owner when a declaration has multiple implementations.
    use syn::parse::Parser;
    let types =
        syn::punctuated::Punctuated::<Type, syn::Token![,]>::parse_terminated.parse(args)?;
    if let Some(extra) = types.iter().nth(2) {
        return Err(syn::Error::new_spanned(
            extra,
            "expected declaration and optional metadata owner",
        ));
    }
    let declaration = types.first().cloned().unwrap_or_else(|| (**state).clone());
    let (imp, _, bounds) = item.generics.split_for_impl();
    let senders = model
        .init
        .as_ref()
        .map_or(&[][..], |init| &init.senders[..]);
    let (paths, sender_types): (Vec<_>, Vec<_>) =
        senders.iter().map(|(path, ty)| (literal(path), ty)).unzip();
    let initializer = model.init.as_ref().map(|init| {
        let id = &init.id;
        let args: Vec<_> = (0..paths.len()).map(|i| quote::format_ident!("sender_{i}")).collect();
        let call = quote!(Self::#id(config #(, #args)*));
        let result = if init.fallible { call } else { quote!(::core::result::Result::Ok(#call)) };
        let config = quote!(<Self::Declaration as #api::Reactor>::Config);
        if paths.is_empty() {
            quote! {impl #imp #api::Initialize for #state #bounds{
                fn initialize(config:#config)->::core::result::Result<Self,#api::Error>{#result}
            }}
        } else {
            quote! {
                impl #imp #api::InitializeWithSenders for #state #bounds {
                    type Senders = (#(#sender_types,)*);
                    fn initialize_with_senders(config: #config, (#(#args,)*): Self::Senders)
                        -> ::core::result::Result<Self,#api::Error> { #result }
                }
                #api::__hosted_items! {
                    impl #imp #api::HostedInitialize for #state #bounds {
                        fn bind(inputs: &mut #api::SenderBindings<'_>) -> ::core::result::Result<
                            impl FnOnce(#config) -> ::core::result::Result<Self,#api::Error> + 'static, #api::Error> {
                            let senders = (#(inputs.sender(#paths)?,)*);
                            Ok(move |config| <Self as #api::InitializeWithSenders>::initialize_with_senders(config, senders))
                        }
                    }
                }
            }
        }
    });
    let (signatures, bodies): (Vec<_>, Vec<_>) =
        model.reactions.iter().map(|r| callback(&api, r)).unzip();
    let owner = match output {
        Output::Executable => &**state,
        Output::Metadata => types.get(1).unwrap_or(&declaration),
    };
    let checks = model
        .reactions
        .iter()
        .map(|r| super::check::reaction(&api, r));
    let registration = if initializer.is_some() && matches!(output, Output::Executable) {
        quote! { #api::__hosted_items!{
            fn registration()->Option<#api::Registration> where <Self::Declaration as #api::Reactor>::Config:'static {
                Some(#api::Registration::of::<Self>(Self::implementation_name()))
            }
        }}
    } else {
        quote! {}
    };
    let source = initializer.as_ref().map(|_| {
        quote! {
            const SENDERS: &'static [(&'static str, ::core::any::TypeId)] =
                &[#((#paths, <#sender_types>::payload_type()),)*];
            fn initializer_source() -> ::core::option::Option<(&'static str, &'static str)> {
                ::core::option::Option::Some((::core::module_path!(), ::core::stringify!(#api)))
            }
        }
    });
    let description = quote! {
        impl #imp #api::Describe for #owner #bounds{
            type Declaration=#declaration;
            fn declaration_name()->&'static str{ stringify!(#declaration) }
            fn implementation_name()->&'static str{ stringify!(#state) }
            #source
            #registration
            fn describe<__BoomerangResult>(emit:impl ::core::ops::FnOnce(&[#api::Signature<'_>])->__BoomerangResult)->__BoomerangResult{
                let _ = || { #(#checks)* };
                emit(&[#(#signatures),*])
            }
        }
    };
    if matches!(output, Output::Metadata) {
        return Ok(description);
    }
    let keys = model
        .reactions
        .iter()
        .map(|r| super::path::key(&api, &r.id))
        .collect::<Vec<_>>();
    let names = model.reactions.iter().map(|r| &r.id);
    let indices = 0..keys.len();
    Ok(quote! {#item #description #initializer
        #(
            impl #imp #api::InvokeReaction<#keys> for #state #bounds {
                #[inline(always)]
                fn invoke_reaction(&mut self, frame: &#api::Frame<'_>) -> #api::InvocationResult {
                    #bodies
                }
            }
        )*
        impl #imp #api::ReactorImplementation for #state #bounds {
            fn invoke(&mut self, id: &str, frame: &#api::Frame<'_>) -> #api::InvocationResult {
                const NAMES: &[&str] = &[#(stringify!(#names)),*];
                let index = NAMES.iter().position(|name| *name == id).ok_or("unknown callback")?;
                <Self as #api::ReactorImplementation>::invoke_index(self, index, frame)
            }
            fn invoke_index(&mut self, index: usize, frame: &#api::Frame<'_>) -> #api::InvocationResult {
                match index {
                    #(#indices => <Self as #api::InvokeReaction<#keys>>::invoke_reaction(self, frame),)*
                    _ => ::core::result::Result::Err("unknown callback"),
                }
            }
        }
    })
}
/// Generate a signature and invocation body from the same reaction.
fn callback(api: &TokenStream, row: &Reaction) -> (TokenStream, TokenStream) {
    let Reaction {
        id,
        mutable,
        triggers,
        priority,
        deadline,
        effect,
        mode,
        params,
        ..
    } = row;
    let triggers = triggers.iter().map(ToString::to_string);
    let deadline = match deadline {
        Some(d) => {
            let limit = d.limit.to_string();
            let response = match &d.on_miss {
                OnMiss::Handler(handler) => {
                    quote!(#api::DeadlineMiss::Handler(stringify!(#handler)))
                }
                OnMiss::Policy(policy) => quote!(#api::DeadlineMiss::#policy),
            };
            quote!(::core::option::Option::Some((#limit, #response)))
        }
        None => quote!(::core::option::Option::None),
    };
    let mode = mode
        .as_ref()
        .map_or_else(|| quote!(""), |m| quote!(#api::Mode::name(#m)));
    let mut args = Vec::new();
    let mut invoke = Vec::new();
    for (index, (ty, binding)) in params.iter().enumerate() {
        let (annotation, path) = match binding {
            Binding::Infer => (quote!(Infer), quote!("")),
            Binding::Reset(m) => (quote!(Reset), quote!(#api::Mode::name(#m))),
            Binding::History(m) => (quote!(History), quote!(#api::Mode::name(#m))),
            Binding::Trigger(p) => (quote!(Trigger), literal(p)),
            Binding::Read(p) => (quote!(Read), literal(p)),
            Binding::Write(p) => (quote!(Write), literal(p)),
            Binding::Schedule(p) => (quote!(Schedule), literal(p)),
        };
        let trigger = matches!(binding, Binding::Trigger(_));
        args.push(
            quote!(<#ty as #api::Param>::arg(#path,#trigger).bind(#api::Binding::#annotation)),
        );
        invoke.push(quote!(<#ty as #api::Param>::get(frame,#index)?));
    }
    let contract = match effect {
        Some(Effect::Unsupervised) => {
            quote!(::core::option::Option::Some(#api::EffectContract::Unsupervised))
        }
        Some(Effect::Supervised) => {
            quote!(::core::option::Option::Some(#api::EffectContract::Supervised))
        }
        None => quote!(::core::option::Option::None),
    };
    let signature = quote!(#api::Signature{
        id:stringify!(#id),effect:#contract,priority:#priority,mode:#mode,mutable:#mutable,
        deadline:#deadline,triggers:&[#(#triggers),*],args:&[#(#args),*],
    });
    let call = quote!(self.#id(#(#invoke),*));
    let result = match effect {
        Some(Effect::Unsupervised) => quote!({
            #call;
            ::core::result::Result::Ok(#api::OutputOutcome::Unsupervised)
        }),
        Some(Effect::Supervised) => {
            quote!(::core::result::Result::Ok(#api::OutputOutcome::from(#api::EffectReturn::effect(#call))))
        }
        None => quote!(#api::ReactionReturn::outcome(#call).map(#api::OutputOutcome::from)),
    };
    (signature, quote! {frame.validate(&[#(#args),*])?;#result})
}
/// Quote a resource path as a string literal for the generated signature.
fn literal(path: &super::path::ResourcePath) -> TokenStream {
    let value = path.to_string();
    quote!(#value)
}
