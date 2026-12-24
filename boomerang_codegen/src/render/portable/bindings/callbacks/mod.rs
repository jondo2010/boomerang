//! Typed input resolution, authored callback methods, and reaction selection.

use super::{indices, PortTables, RenderContext};
use boomerang_runtime_types::image::ReactionIndex;
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use std::collections::BTreeMap;

mod arguments;
mod authored;
use arguments::{Arguments, Output};

/// Instances with the same typed signature and authored operation share one method.
fn callback_method(
    methods: &mut BTreeMap<String, (syn::Ident, TokenStream)>,
    name: syn::Ident,
    definition: TokenStream,
) -> syn::Ident {
    methods
        .entry(definition.to_string())
        .or_insert_with(|| {
            let method = quote! {
                #[inline(always)]
                #[allow(clippy::type_complexity)]
                fn #name #definition
            };
            (name, method)
        })
        .0
        .clone()
}

/// Generated dispatch and frame code for one Enclave.
pub(super) struct Callbacks {
    /// Independent callback frames and their borrowing methods.
    pub frames: TokenStream,
    /// Single-callback dispatcher with typed input resolution.
    pub call_at: TokenStream,
    /// Optional hooks for paired current-tag port storage.
    pub direct_input_hooks: Option<TokenStream>,
}

/// Renders callback dispatch from compiled reactions and their arguments.
pub(super) fn render(
    context: &RenderContext<'_>,
    tables: &PortTables,
    variant_count: usize,
) -> anyhow::Result<Callbacks> {
    let other_payload = (variant_count != 1).then(|| quote!(_ => None,));
    let mut reactions = ReactionBindings::default();
    for reaction in context.image.reactions().keys() {
        let arguments = arguments::render(context, tables, reaction, other_payload.as_ref())?;
        reactions.add(
            context,
            tables,
            reaction,
            arguments,
            authored::call(context, reaction)?,
        );
    }

    Ok(Callbacks {
        call_at: render_call_at(context, &reactions.dispatch),
        direct_input_hooks: render_direct_input_hooks(context, tables, &reactions.output_dispatch),
        frames: reactions.render_frames(context),
    })
}

/// Per-reaction definitions and match arms in image order.
/// Identical input tuples and callback bodies reuse the first definition.
#[derive(Default)]
struct ReactionBindings {
    /// One frame variant per compiled reaction.
    frame_variants: Vec<TokenStream>,
    /// Typed input resolvers shared by frame and sequential dispatch.
    constructors: Vec<TokenStream>,
    /// Dispatch arms that take a reactor borrow from a frame session.
    split_dispatch: Vec<TokenStream>,
    /// Dispatch arms for the sequential callback path.
    dispatch: Vec<TokenStream>,
    /// Dispatch arms for callbacks that publish one direct port output.
    output_dispatch: Vec<TokenStream>,
    /// Dispatch arms that execute a prepared frame.
    execution: Vec<TokenStream>,
    /// Generated input tuple aliases keyed by their concrete types.
    input_aliases: BTreeMap<String, (syn::Ident, TokenStream)>,
    /// Generated callback methods keyed by their equivalent definitions.
    methods: BTreeMap<String, (syn::Ident, TokenStream)>,
}

impl ReactionBindings {
    /// Adds the frame and dispatch code for one reaction.
    fn add(
        &mut self,
        context: &RenderContext<'_>,
        tables: &PortTables,
        reaction: ReactionIndex,
        arguments: Arguments,
        authored: Option<TokenStream>,
    ) {
        let RenderContext {
            image,
            routed,
            direct_ports,
            type_arguments,
            staged,
            commands,
            state_fields,
            factories,
            ..
        } = context;
        let state_types = &factories.state_types;
        let lease_generic = routed.then(|| quote!(L: runtime::storage::LeaseStorage,));
        let split_argument = direct_ports.then(|| quote!(self.current,));
        let current_parameter = direct_ports.then(|| quote!(current: Option<&'a CurrentPorts>,));
        let current_argument = direct_ports.then(|| quote!(current,));
        let row = &image.reactions()[reaction];
        let index = reaction.as_u32();
        let selected = indices::reaction(reaction);
        let callback = context.path(row.binding());
        let state = &tinymap::TinyMapRef::from_slice(state_fields)[row.reactor()];
        let state_type = &tinymap::TinyMapRef::from_slice(state_types)[row.reactor()];
        let frame = format_ident!("R{index}");
        let resolver = format_ident!("inputs_r{index}");

        let Arguments {
            borrowed,
            fields,
            names,
            resolve,
            prepare,
            arguments,
            collect,
            output,
        } = arguments;
        let documented_fields = fields
            .iter()
            .zip(&names)
            .map(|((doc, ty), name)| quote!(#[doc = #doc] #name: #ty));
        let input_types = fields.iter().map(|(_, ty)| ty);
        let tuple = quote!((#(#input_types,)*));
        let lifetime = borrowed.then(|| quote!(<'a>));
        let (alias, _) = self
            .input_aliases
            .entry(tuple.to_string())
            .or_insert_with(|| {
                let name = format_ident!("InputsR{index}");
                (name.clone(), quote!(type #name #lifetime = #tuple;))
            });
        let inputs_type = quote!(#alias #lifetime);
        let inputs_pattern = quote!((#(#names,)*));
        let lease_inference = routed.then(|| quote!(_,));
        self.frame_variants.push(quote! {
            #[doc = "Borrowed inputs and exclusive state for one compiled reaction."]
            #frame {
                #[doc = "Exact invocation tag."] tag: runtime::time::Tag,
                #[doc = "Exclusively borrowed reactor state."] state: &'a mut #state_type,
                #(#documented_fields,)*
            }
        });
        self.constructors.push(quote! {
            /// Borrow the typed inputs for this reaction at the selected tag.
            #[inline(always)]
            #[allow(unused_variables, clippy::type_complexity)]
            fn #resolver<const DIRECT_INPUTS: bool, #lease_generic S: runtime::storage::scheduler::SchedulerStorage, E: runtime::sched::effects::EffectPolicy<Permits = ()>>(
                tag: runtime::time::Tag, #current_parameter
                machine: &runtime::sched::machine::Machine<'_, S, E>, pool: &'a Pool #type_arguments,
            ) -> Option<#inputs_type> {
                #(#resolve)*
                Some(#inputs_pattern)
            }

        });
        self.split_dispatch.push(quote! {
            #selected => {
                let state = self.#state.take()?;
                let #inputs_pattern = InvocationFrame::#resolver::<false, #lease_inference _, _>(
                    tag, #split_argument machine, pool,
                )?;
                Some(InvocationFrame::#frame { tag, state, #(#names,)* })
            }
        });
        let call =
            authored.unwrap_or_else(|| quote!(#callback(&mut context, state, #(#arguments),*)));
        let call = if context.hosted {
            let enclave = image.id().to_string();
            quote!(::boomerang_hosted::federated::trace_reaction(
                super::COORDINATION_IDENTITY, super::MEMBER, #enclave, #selected, tag, || #call
            ))
        } else {
            call
        };
        let body = if *direct_ports && collect.len() == 1 {
            let Output {
                port: key,
                ty,
                slot: name,
                variant,
            } = output.expect("single output");
            let field = tables.field(key);
            let port = indices::port(key);
            let raw = callback_method(
                &mut self.methods,
                format_ident!("body_r{index}"),
                quote! {
                    (tag: runtime::time::Tag, state: &'a mut #state_type, #inputs_pattern: #inputs_type,
                        staging: &mut runtime::execution::context::Staging<#staged, #commands>,
                        _reject: &mut impl FnMut(runtime::error::ExecutionError),
                    ) -> (runtime::execution::invocation::CallbackOutcome, runtime::execution::context::OutputSlot<#ty>) {
                        let mut context = runtime::execution::context::Context::new(tag, staging);
                        #(#prepare)*
                        (#call, #name)
                    }
                },
            );
            self.output_dispatch.push(quote! {
                #selected => {
                    let Some(inputs) = InvocationFrame::#resolver::<true, _, _>(
                        tag, Some(&self.states.current), invocation.machine(), &self.storage.pool,
                    ) else { return Ok(runtime::execution::invocation::CallbackOutcome::INVALID_CALLBACK) };
                    let (outcome, output) = InvocationFrame::#raw(
                        tag, &mut self.states.authored.#state, inputs, &mut self.storage.staging,
                        &mut |error| invocation.reject(error),
                    );
                    invocation.collect_output(outcome, #port, output, &mut self.storage.pool,
                        &mut self.states.current.#field, &mut self.storage.staging, #staged::#variant)
                }
            });
            quote! {
                let (mut outcome, mut #name) = Self::#raw(tag, state, inputs, staging, _reject);
                #(#collect)*
                outcome
            }
        } else {
            let result = if collect.is_empty() {
                call
            } else {
                quote! { let mut outcome = #call; #(#collect)* outcome }
            };
            quote! { let #inputs_pattern = inputs; let mut context = runtime::execution::context::Context::new(tag, staging); #(#prepare)* #result }
        };
        let invoke = callback_method(
            &mut self.methods,
            format_ident!("invoke_r{index}"),
            quote! {
                (
                    tag: runtime::time::Tag,
                    state: &'a mut #state_type,
                    inputs: #inputs_type,
                    staging: &mut runtime::execution::context::Staging<#staged, #commands>,
                    _reject: &mut impl FnMut(runtime::error::ExecutionError),
                ) -> runtime::execution::invocation::CallbackOutcome {
                    #body
                }
            },
        );
        let inputs = if names.is_empty() {
            quote!(())
        } else {
            quote!(InvocationFrame::#resolver::<DIRECT_INPUTS, #lease_inference _, _>(
                tag, #current_argument machine, pool,
            )?)
        };
        self.dispatch.push(quote! {
            #selected => Some(InvocationFrame::#invoke(tag, &mut states.#state, #inputs, staging, reject)),
        });
        self.execution.push(quote! {
            Self::#frame { tag, state, #(#names,)* } => Self::#invoke(tag, state, #inputs_pattern, staging, reject)
        });
    }

    /// Emits checked frame sessions and typed callback execution.
    fn render_frames(self, context: &RenderContext<'_>) -> TokenStream {
        let RenderContext {
            routed,
            type_arguments,
            staged,
            commands,
            ..
        } = context;
        let lease_generic = routed.then(|| quote!(L: runtime::storage::LeaseStorage,));
        let session = routed.then(|| quote!(, L: runtime::storage::LeaseStorage));
        let lease_argument = routed.then(|| quote!(, L));
        let Self {
            frame_variants,
            constructors,
            split_dispatch,
            execution,
            input_aliases,
            methods,
            ..
        } = self;
        let bodies = methods.into_values().map(|(_, definition)| definition);
        let input_aliases = input_aliases
            .into_values()
            .map(|(_, definition)| definition);
        quote! {
            /// Callback-owned commands and concrete outputs for one issued invocation.
            pub type InvocationJournal = runtime::execution::context::Staging<#staged, #commands>;

            /// Borrows reactor state and immutable input backing for a set of issued callbacks.
            pub struct InvocationSession<'a #session> {
                borrows: InvocationBorrows<'a>,
                pool: &'a Pool #type_arguments,
            }

            impl<'a #session> InvocationSession<'a #lease_argument> {
                /// Prepares the checked callback selected by the execution driver's timing policy.
                ///
                /// One reactor can enter at most one frame per session.
                /// The Machine stays borrowed while a frame is live.
                pub fn prepare<S: runtime::storage::scheduler::SchedulerStorage, E: runtime::sched::effects::EffectPolicy<Permits = ()>>(
                    &mut self,
                    machine: &'a runtime::sched::machine::Machine<'_, S, E>,
                    ticket: &runtime::execution::invocation::Invocation<()>,
                    selected: runtime::execution::invocation::ActualInvocation,
                ) -> Result<InvocationFrame<'a>, runtime::error::ExecutionError> {
                    if self.pool.epoch() != machine.profile().epoch
                        || !machine.image().same_backing(&<Definition #type_arguments as runtime::execution::application::ApplicationDefinition>::schedule())
                    {
                        return Err(runtime::error::ExecutionError::StaleIdentity);
                    }
                    let reaction = machine.binding_callback(ticket, selected)?;
                    self.borrows.prepare(reaction, ticket.tag(), machine, self.pool)
                        .ok_or(runtime::error::ExecutionError::Invocation)
                }
            }

            impl<'a #session> runtime::execution::driver::FrameSession<'a> for InvocationSession<'a #lease_argument> {
                type Frame = InvocationFrame<'a>;

                fn prepare<S: runtime::storage::scheduler::SchedulerStorage, E: runtime::sched::effects::EffectPolicy<Permits = ()>>(
                    &mut self,
                    machine: &'a runtime::sched::machine::Machine<'_, S, E>,
                    ticket: &runtime::execution::invocation::Invocation<()>,
                    selected: runtime::execution::invocation::ActualInvocation,
                ) -> Result<Self::Frame, runtime::error::ExecutionError> {
                    Self::prepare(self, machine, ticket, selected)
                }
            }

            impl runtime::execution::driver::CallbackFrame for InvocationFrame<'_> {
                type Journal = InvocationJournal;

                fn run(
                    self,
                    journal: &mut Self::Journal,
                    reject: &mut impl FnMut(runtime::error::ExecutionError),
                ) -> runtime::execution::invocation::CallbackOutcome {
                    self.invoke_with_rejection(journal, reject)
                }
            }

            impl<'a> InvocationBorrows<'a> {
                /// Prepare independent frames without retaining a machine or pool reference in the callback.
                ///
                /// Unknown reactions return `None` without taking state.
                /// A selected reactor's borrow leaves this session even if its input identity is invalid.
                pub fn prepare<#lease_generic S: runtime::storage::scheduler::SchedulerStorage, E: runtime::sched::effects::EffectPolicy<Permits = ()>>(
                    &mut self, selected: ReactionIndex, tag: runtime::time::Tag,
                    machine: &runtime::sched::machine::Machine<'_, S, E>, pool: &'a Pool #type_arguments,
                ) -> Option<InvocationFrame<'a>> {
                    match selected { #(#split_dispatch)* _ => None }
                }
            }
            /// One reaction's borrowed inputs and exclusive state, independent from the application owner.
            pub enum InvocationFrame<'a> { #(#frame_variants,)* }
            #(#input_aliases)*
            impl<'a> InvocationFrame<'a> {
                #(#constructors)*
                #(#bodies)*
                /// Execute outside machine mutation with exclusively borrowed invocation-local output storage.
                #[allow(unused_mut)]
                #[inline(always)]
                pub fn invoke(self, staging: &mut runtime::execution::context::Staging<#staged, #commands>) -> runtime::execution::invocation::CallbackOutcome {
                    self.invoke_with_rejection(staging, &mut |_| {})
                }

                /// Execute the frame and report an output rejection before its value drops.
                #[inline(always)]
                pub fn invoke_with_rejection(
                    self, staging: &mut runtime::execution::context::Staging<#staged, #commands>,
                    reject: &mut impl FnMut(runtime::error::ExecutionError),
                ) -> runtime::execution::invocation::CallbackOutcome {
                    match self { #(#execution,)* }
                }
            }
        }
    }
}

/// Emits the sequential dispatcher over compiled reaction indices.
fn render_call_at(context: &RenderContext<'_>, dispatch: &[TokenStream]) -> TokenStream {
    let RenderContext {
        direct_ports,
        staged,
        commands,
        type_arguments,
        ..
    } = context;
    let current_call_parameter = direct_ports.then(|| quote!(current: Option<&CurrentPorts>,));
    quote! {
        fn call_at<const DIRECT_INPUTS: bool, S: runtime::storage::scheduler::SchedulerStorage, E: runtime::sched::effects::EffectPolicy<Permits = ()>>(
            states: &mut States,
            #current_call_parameter
            pool: &Pool #type_arguments,
            staging: &mut runtime::execution::context::Staging<#staged, #commands>,
            (selected, tag): (ReactionIndex, runtime::time::Tag),
            machine: &runtime::sched::machine::Machine<'_, S, E>,
            reject: &mut impl FnMut(runtime::error::ExecutionError),
        ) -> Option<runtime::execution::invocation::CallbackOutcome> {
            match selected { #(#dispatch)* _ => None }
        }
    }
}

/// Emits input and output hooks for paired typed port storage.
fn render_direct_input_hooks(
    context: &RenderContext<'_>,
    tables: &PortTables,
    output_dispatch: &[TokenStream],
) -> Option<TokenStream> {
    context.direct_ports.then(|| {
        let checks = context.image.ports().keys().map(|port| {
            let field = tables.field(port);
            let key = indices::port(port);
            quote!(self.states.current.#field.value(#key).is_none())
        });
        let fallback = quote! {
            let outcome = Self::call_at::<true, _, _>(&mut self.states.authored, Some(&self.states.current),
                &self.storage.pool, &mut self.storage.staging, (selected, tag), invocation.machine(), &mut |e| invocation.reject(e))
                .unwrap_or(runtime::execution::invocation::CallbackOutcome::INVALID_CALLBACK);
            invocation.finish_staged(outcome, &self.storage.staging)
        };
        let dispatch = if output_dispatch.is_empty() {
            fallback
        } else {
            quote!(match selected { #(#output_dispatch)* _ => { #fallback } })
        };
        quote! {
            fn direct_ports_match(&self, epoch: runtime::time::ExecutionEpoch) -> Option<bool> {
                Some(self.storage.pool.epoch() == epoch #(&& #checks)*)
            }

            fn stage_with_direct_ports<S: runtime::storage::scheduler::SchedulerStorage, E: runtime::sched::effects::EffectPolicy<Permits = ()>, F: runtime::execution::failure::FailureSignal>(
                &mut self, invocation: runtime::execution::driver::LogicalInvocation<'_, '_, S, E, F>,
            ) -> Result<runtime::execution::invocation::CallbackOutcome, runtime::error::ExecutionError> {
                let tag = invocation.tag();
                let selected = invocation.reaction();
                #dispatch
            }
        }
    })
}
