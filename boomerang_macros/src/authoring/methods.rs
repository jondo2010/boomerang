//! Emit the two consumers from a single validated syntax model.
use super::{
    api,
    syntax::{Binding, Effect, OnMiss, Parameter, Reaction},
    validate,
};
use proc_macro2::{Span, TokenStream};
use quote::{quote, quote_spanned};
use syn::{Ident, ItemImpl, Result, Type};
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
    let manual = super::take(&mut item.attrs, "init")?;
    if let Some(attr) = &manual {
        if attr.parse_args::<syn::Ident>()? != "manual" {
            return Err(syn::Error::new_spanned(
                attr,
                "expected #[init(manual)] on the impl",
            ));
        }
        if model.init.is_some() {
            return Err(syn::Error::new_spanned(
                attr,
                "remove the method initializer when implementing Initialize manually",
            ));
        }
    }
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
        let mut arguments = args.clone();
        if let Some(index) = init.clock {
            arguments.insert(index, quote::format_ident!("clock"));
        }
        let call = quote!(Self::#id(config #(, #arguments)*));
        let result = if init.fallible { call } else { quote!(::core::result::Result::Ok(#call)) };
        let config = quote!(<Self::Declaration as #api::Reactor>::Config);
        if init.clock.is_some() {
            quote! {
                #api::__hosted_items! {
                    impl #imp #api::HostedInitialize for #state #bounds {
                        fn bind(inputs: &mut #api::SenderBindings<'_>) -> ::core::result::Result<
                            impl FnOnce(#config, ::core::option::Option<#api::ExecutionClock>) -> ::core::result::Result<Self,#api::Error> + 'static, #api::Error> {
                            #(let #args: #sender_types = inputs.sender(#paths)?;)*
                            Ok(move |config, clock: ::core::option::Option<#api::ExecutionClock>| {
                                let clock = clock.ok_or("#[clock] requires native pacing")?;
                                #result
                            })
                        }
                    }
                }
            }
        } else if paths.is_empty() {
            let initialize = quote_spanned!(init.span=>Initialize);
            quote! {impl #imp #api::#initialize for #state #bounds{
                fn initialize(config:#config)->::core::result::Result<Self,#api::Error>{#result}
            }}
        } else {
            let initialize = quote_spanned!(init.span=>InitializeWithSenders);
            quote! {
                impl #imp #api::#initialize for #state #bounds {
                    type Senders = (#(#sender_types,)*);
                    fn initialize_with_senders(config: #config, (#(#args,)*): Self::Senders)
                        -> ::core::result::Result<Self,#api::Error> { #result }
                }
                #api::__hosted_items! {
                    impl #imp #api::HostedInitialize for #state #bounds {
                        fn bind(inputs: &mut #api::SenderBindings<'_>) -> ::core::result::Result<
                            impl FnOnce(#config, ::core::option::Option<#api::ExecutionClock>) -> ::core::result::Result<Self,#api::Error> + 'static, #api::Error> {
                            let senders = (#(inputs.sender(#paths)?,)*);
                            Ok(move |config, _| <Self as #api::InitializeWithSenders>::initialize_with_senders(config, senders))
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
    let explicit = initializer.is_some() || manual.is_some();
    let registration = if explicit && matches!(output, Output::Executable) {
        quote! { #api::__hosted_items!{
            fn registration()->Option<#api::Registration> where <Self::Declaration as #api::Reactor>::Config:'static {
                Some(#api::Registration::of::<Self>(Self::implementation_name()))
            }
        }}
    } else {
        quote! {}
    };
    let source = explicit.then(|| {
        let requires_clock = model.init.as_ref().is_some_and(|init| init.clock.is_some());
        quote! {
            const REQUIRES_CLOCK: bool = #requires_clock;
            const SENDERS: &'static [(&'static str, ::core::any::TypeId)] =
                &[#((#paths, <#sender_types>::payload_type()),)*];
            fn initializer_source() -> ::core::option::Option<(&'static str, &'static str)> {
                (!Self::REQUIRES_CLOCK).then_some((::core::module_path!(), ::core::stringify!(#api)))
            }
        }
    });
    let automatic = (!explicit && matches!(output, Output::Executable))
        .then(|| quote!(impl #imp #api::initialization::Automatic for #state #bounds {}));
    let fallback = automatic.as_ref().map(|_| quote! {
        fn initializer_source() -> ::core::option::Option<(&'static str, &'static str)> {
            use #api::initialization::DescriptionOnly as _;
            #api::initialization::State::<Self>::AVAILABLE.then_some((::core::module_path!(), ::core::stringify!(#api)))
        }
        #api::__hosted_items! {
            fn registration() -> Option<#api::Registration> where <Self::Declaration as #api::Reactor>::Config:'static {
                use #api::initialization::DescriptionOnly as _;
                #api::initialization::State::<Self>::registration()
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
            #fallback
            fn describe<__BoomerangResult>(emit:impl ::core::ops::FnOnce(&[#api::Signature<'_>])->__BoomerangResult)->__BoomerangResult{
                let _ = || { #(#checks)* };
                emit(&[#(#signatures),*])
            }
        }
    };
    if matches!(output, Output::Metadata) {
        return Ok(description);
    }
    let mut adapters = Vec::new();
    let mut methods = Vec::new();
    let mut indices = Vec::new();
    // Generated names must not share a source location with the authored method.
    for (index, reaction) in model.reactions.iter().enumerate() {
        let name = &reaction.id;
        adapters.push(quote::format_ident!(
            "__boomerang_invoke_{}",
            name,
            span = Span::call_site()
        ));
        methods.push(quote::format_ident!(
            "__METHOD_{}",
            name,
            span = Span::call_site()
        ));
        indices.push(
            u32::try_from(index)
                .map_err(|_| syn::Error::new_spanned(name, "too many reactions"))?,
        );
    }
    Ok(quote! {#item #description #initializer #automatic
        impl #imp #state #bounds {
            #(
                #[doc(hidden)]
                #[inline(always)]
                pub fn #adapters(&mut self, frame: &#api::Frame<'_>) -> #api::InvocationResult {
                    #bodies
                }
            )*
        }
        impl #imp #api::ReactorImplementation for #state #bounds {
            #[allow(non_upper_case_globals)]
            fn invoke(&mut self, method: #api::MethodIndex, frame: &#api::Frame<'_>) -> #api::InvocationResult {
                #(
                    const #methods: #api::MethodIndex = #api::MethodIndex::new(#indices);
                )*
                match method {
                    #(#methods => self.#adapters(frame),)*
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
    let mut constants = Vec::new();
    for (index, param) in params.iter().enumerate() {
        let Parameter {
            ty,
            binding,
            label,
            span,
        } = param;
        let (annotation, path) = match binding {
            Binding::Infer => (quote!(Infer), quote!("")),
            Binding::Reset(m) => (quote_spanned!(*span=>Reset), quote!(#api::Mode::name(#m))),
            Binding::History(m) => (quote_spanned!(*span=>History), quote!(#api::Mode::name(#m))),
            Binding::Trigger(p) => (quote_spanned!(*span=>Trigger), literal(p)),
            Binding::Read(p) => (quote_spanned!(*span=>Read), literal(p)),
            Binding::Write(p) => (quote_spanned!(*span=>Write), literal(p)),
            Binding::Schedule(p) => (quote_spanned!(*span=>Schedule), literal(p)),
        };
        let trigger = matches!(binding, Binding::Trigger(_));
        args.push(
            quote!(<#ty as #api::Param>::arg(#path,#trigger).bind(#api::Binding::#annotation)),
        );
        let key = match label {
            Some(name) => {
                quote::format_ident!("__ARG_{}_{}", index, name, span = Span::call_site())
            }
            None => quote::format_ident!("__ARG_{}", index),
        };
        let index = u32::try_from(index).expect("argument count fits in u32");
        constants.push(quote! {
            #[allow(non_upper_case_globals)]
            const #key: #api::ArgumentIndex = #api::ArgumentIndex::new(#index);
        });
        invoke.push(quote!(frame.get(#key)?));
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
    // Associate consumed annotations with their documented Signature fields.
    let field = |attr: &str, name: &str| {
        let span = row
            .annotations
            .iter()
            .find(|id| *id == attr)
            .map_or_else(Span::call_site, Ident::span);
        Ident::new(name, span)
    };
    let triggers_field = field("reaction", "triggers");
    let effect_field = field("effect", "effect");
    let priority_field = field("priority", "priority");
    let mode_field = field("mode", "mode");
    let deadline_field = field("deadline", "deadline");
    let signature = quote!(#api::Signature {
        id: stringify!(#id),
        #effect_field: #contract,
        #priority_field: #priority,
        #mode_field: #mode,
        mutable: #mutable,
        #deadline_field: #deadline,
        #triggers_field: &[#(#triggers),*],
        args: &[#(#args),*],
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
    (
        signature,
        quote! {#(#constants)* frame.validate(&[#(#args),*])?;#result},
    )
}
/// Quote a resource path as a string literal for the generated signature.
fn literal(path: &super::path::ResourcePath) -> TokenStream {
    let value = path.to_string();
    quote!(#value)
}
