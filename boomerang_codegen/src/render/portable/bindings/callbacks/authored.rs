//! Project lease borrows onto the same frame as live and closed typed applications.
use super::RenderContext;
use anyhow::{bail, Context};
use boomerang_builder::compiler::{ArgumentBinding, RequiredBinding, StablePathSegment};
use boomerang_runtime_types::image::ReactionIndex;
use proc_macro2::TokenStream;
use quote::{format_ident, quote};

/// Build one callback using the already resolved inputs and the existing command journal.
pub(super) fn call(
    context: &RenderContext<'_>,
    key: ReactionIndex,
) -> anyhow::Result<Option<TokenStream>> {
    let image = context.image;
    let binding = image
        .required_bindings()
        .get(image.reactions()[key].binding())
        .context("missing reaction")?;
    let Some(target) = &context.exports[binding.implementation()].authored else {
        return Ok(None);
    };
    let api = &target.facade;
    let RequiredBinding::Reaction { reaction, .. } = binding else {
        bail!("expected reaction binding")
    };
    let Some(StablePathSegment::Name(name)) = reaction.path().segments().last() else {
        bail!("expected method name")
    };
    let method = image
        .reactor_declarations()
        .find(|(id, _, _)| *id == binding.component())
        .and_then(|(_, decl, _)| decl.reactions.iter().find(|m| m.name == **name))
        .context("missing method declaration")?;
    let args = &tinymap::TinyMapRef::from_slice(image.callback_arguments())[key];
    let mut slots = Vec::new();
    let mut views = Vec::new();
    let mut outputs = Vec::new();
    let mut index = 0;
    for arg in method.bind_arguments(args)? {
        let input = format_ident!("input{index}");
        let output = format_ident!("arg{index}");
        let (role, path, value) = match arg {
            ArgumentBinding::Read(path, _, _) | ArgumentBinding::ActionRead(path, _, _) => {
                index += 1;
                (
                    quote!(Read),
                    path,
                    quote!(#input.map(|v| v as &dyn core::any::Any)),
                )
            }
            ArgumentBinding::Presence(path, _) => {
                index += 1;
                (quote!(Presence), path, quote!(Some(&#input)))
            }
            ArgumentBinding::Schedule(path, action) => {
                index += 1;
                let ty = context.path(
                    image.actions()[action]
                        .binding()
                        .context("missing action payload")?,
                );
                let key = super::indices::action(action);
                let staged = &context.staged;
                let variant = format_ident!("A{}", action.as_u32());
                outputs.push(quote! {
                    #api::portable::RoutedCommand::Schedule(#path, delay, value) => {
                        let slot = value.downcast_mut::<Option<#ty>>().ok_or("invalid action type")?;
                        let Some(value) = slot.take() else { return Err("missing action payload") };
                        writer.schedule(#key, core::time::Duration::from_nanos(delay), #staged::#variant(value))
                            .map_err(|rejected| {
                                #[allow(irrefutable_let_patterns)]
                                let #staged::#variant(rejected) = rejected else { unreachable!("rejection preserves the scheduled variant") };
                                *slot = Some(rejected);
                                "action command rejected"
                            })
                    }
                });
                (quote!(Schedule), path, quote!({ let _ = #input; None }))
            }
            ArgumentBinding::Write(path, port) => {
                index += 1;
                views.push(quote!(let #output = #output.writer();));
                let ty = context.path(image.ports()[port].binding());
                outputs.push(quote! {
                    #api::portable::RoutedCommand::Publish(#path, value) => {
                        let Some(value) = value.downcast_mut::<Option<#ty>>().and_then(Option::take) else { return Err("invalid output type") };
                        writer.set_output(&#output, value);
                        Ok(())
                    }
                });
                (quote!(Write), path, quote!({ let _ = #input; None }))
            }
            ArgumentBinding::Tag => (quote!(Tag), "", quote!(None)),
            ArgumentBinding::Stop => (quote!(Stop), "", quote!(None)),
            _ => bail!("unsupported routed parameter in {name}"),
        };
        slots.push(
            quote!(#api::Slot { role: #api::Role::#role, path:#path, value:#value, members:&[] }),
        );
    }
    let bytes = name.bytes();
    Ok(Some(quote! {{
        let writer = context.writer();
        #(#views)*
        #api::portable::routed_invoke::<(#(#api::check::Byte<#bytes>,)*)>(state, tag, &[#(#slots),*], _reject, |command| match command {
            #(#outputs)*
            #api::portable::RoutedCommand::Stop(delay) => writer.stop(runtime::sched::lifecycle::StopRequest::Graceful { delay:core::time::Duration::from_nanos(delay) }).map_err(|_| "stop command rejected"),
            _ => Err("invalid routed command"),
        })
    }}))
}
