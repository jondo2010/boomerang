//! Resolve authored callback arguments and collect output effects in declaration order.
use super::{indices, PortTables, RenderContext};
use boomerang_builder::compiler::CallbackArgument;
use boomerang_runtime_types::image::{PortIndex, ReactionIndex, TransitionKind};
use proc_macro2::TokenStream;
use quote::{format_ident, quote};

/// Typed metadata for the direct publication path of one output port.
pub(super) struct Output {
    /// Compiled destination port.
    pub(super) port: PortIndex,
    /// Concrete type of the port value.
    pub(super) ty: TokenStream,
    /// Local variable that retains the callback output.
    pub(super) slot: syn::Ident,
    /// Payload variant that owns the port value.
    pub(super) variant: syn::Ident,
}

/// Code fragments for the arguments of one reaction callback.
#[derive(Default)]
pub(super) struct Arguments {
    /// Whether the generated argument tuple borrows any input values.
    pub(super) borrowed: bool,
    /// Documentation and types of the frame input fields.
    pub(super) fields: Vec<(&'static str, TokenStream)>,
    /// Local names of the resolved input values.
    pub(super) names: Vec<syn::Ident>,
    /// Statements that resolve runtime input identities to typed references.
    pub(super) resolve: Vec<TokenStream>,
    /// Statements that create callback-local argument backing.
    pub(super) prepare: Vec<TokenStream>,
    /// Expressions passed to the authored callback in declaration order.
    pub(super) arguments: Vec<TokenStream>,
    /// Statements that move callback outputs into the journal.
    pub(super) collect: Vec<TokenStream>,
    /// Metadata for the output when the renderer selects direct publication.
    pub(super) output: Option<Output>,
}

/// Builds typed argument resolution and output collection for one callback.
pub(super) fn render(
    context: &RenderContext<'_>,
    tables: &PortTables,
    reaction: ReactionIndex,
    other_payload: Option<&TokenStream>,
) -> anyhow::Result<Arguments> {
    let image = context.image;
    let staged = &context.staged;
    let external_effect =
        crate::render::image::effect_contract(image.reactions()[reaction].effect_contract());
    let mut result = Arguments::default();
    for (position, arg) in tinymap::TinyMapRef::from_slice(image.callback_arguments())[reaction]
        .iter()
        .enumerate()
    {
        let name = format_ident!("arg{position}");
        let input = format_ident!("input{position}");
        match *arg {
            CallbackArgument::Input(key) | CallbackArgument::Output(key) => {
                result.borrowed = true;
                let ty = context.path(image.ports()[key].binding());
                let borrow = if context.routed_ports.contains(&key) {
                    quote!(value.as_ref())
                } else {
                    quote!(value)
                };
                let port = indices::port(key);
                let variant = format_ident!("P{}", key.as_u32());
                result
                    .fields
                    .push(("Borrowed current-tag port value.", quote!(Option<&'a #ty>)));
                let project = quote!(|payload| match payload {
                    Payload::#variant(value) => Some(#borrow),
                    #other_payload
                });
                let read = if context.direct_ports {
                    let field = tables.field(key);
                    quote!(pool.port_input::<DIRECT_INPUTS, _, _, _>(
                        current.map(|ports| &ports.#field), #port,
                        || machine.port_value(#port), #project,
                    ))
                } else {
                    quote!(pool.input(machine.port_value(#port), #project))
                };
                result.resolve.push(quote!(let #input = #read.ok()?;));
                if matches!(*arg, CallbackArgument::Input(_)) {
                    result.arguments.push(quote!(#input));
                } else {
                    result.prepare.push(
                        quote!(let mut #name = runtime::execution::context::OutputSlot::default();),
                    );
                    result.arguments.push(quote!(runtime::execution::context::OutputRef::with_input(&mut #name, #input)));
                    result.collect.push(quote! {
                        if let Err(_value) = staging.collect_output(#port, &mut #name, #staged::#variant) {
                            _reject(runtime::execution::invocation::callback_failure(&outcome, #external_effect).unwrap_or(runtime::error::ExecutionError::Invocation));
                            outcome.failed = true;
                        }
                    });
                    result.output = Some(Output {
                        port: key,
                        ty,
                        slot: name,
                        variant,
                    });
                }
            }
            CallbackArgument::Action(key) => {
                result.borrowed = true;
                let ty = context.path(
                    image.actions()[key]
                        .binding()
                        .expect("typed callback action"),
                );
                let action = indices::action(key);
                let variant = format_ident!("A{}", key.as_u32());
                result.fields.push((
                    "Borrowed current-tag action value.",
                    quote!(Option<&'a #ty>),
                ));
                result.resolve.push(quote! {
                    let #input = pool.input(machine.action_value(#action), |payload| match payload {
                        Payload::#variant(value) => Some(value),
                        #other_payload
                    }).ok()?;
                });
                result.arguments.push(quote!(runtime::execution::context::ActionRef::new(#input, #action, #staged::#variant)));
            }
            CallbackArgument::Presence(key) => {
                let action = indices::action(key);
                result
                    .fields
                    .push(("Current-tag lifecycle or timer presence.", quote!(bool)));
                result
                    .resolve
                    .push(quote!(let #input = machine.action_present(#action, tag);));
                result
                    .arguments
                    .push(quote!(runtime::execution::context::LifecycleRef::new(#input)));
            }
            CallbackArgument::Mode(effect) => {
                let mode = indices::mode(effect.target);
                let transition = match effect.transition {
                    TransitionKind::Reset => quote!(TransitionKind::Reset),
                    TransitionKind::History => quote!(TransitionKind::History),
                };
                result.arguments.push(quote!(runtime::execution::context::ModeRef(ModeEffectImage { target: #mode, transition: #transition })));
                continue;
            }
            CallbackArgument::Unsupported => {
                anyhow::bail!("replacement callback requires own declared references")
            }
        }
        result.names.push(input);
    }

    Ok(result)
}
