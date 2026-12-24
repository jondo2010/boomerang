//! Concrete state, heterogeneous payload ownership, and declaration-ordered callback dispatch.
//!
//! Generated bindings resolve scheduler handles into typed callback borrows and convert callback outputs into owned runtime handles.
//! `BindingResources` prepares payload slots and the command journal before authored state factories execute.
//! Deployment startup retains these resources until every Enclave completes preparation.
//! Routed ports contain platform-selected immutable lease tokens; callback staging contains the authored concrete values.
//! Only outbound source ports require lease pools. Inbound ports receive retained tokens from their source backing.

use crate::{PayloadExports, PortableOptions};
use boomerang_builder::compiler::{direct_binding_symbol, ImplementationId, OwnedEnclaveImage};
use boomerang_runtime_types::image::*;
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use std::collections::{BTreeMap, BTreeSet};

use super::indices;

mod callbacks;
mod current_ports;
mod payloads;
mod states;
use current_ports::PortTables;
pub(super) use states::{factory_types, FactoryTypes};

/// Compiler inputs and type choices shared by the binding renderers.
struct RenderContext<'a> {
    /// Compiled topology and binding slots for this Enclave.
    image: &'a OwnedEnclaveImage,
    /// Concrete type and callback exports for each implementation.
    exports: &'a BTreeMap<ImplementationId, PayloadExports>,
    /// Emit member trace events only for the hosted RTI adapter.
    hosted: bool,
    /// Whether the Enclave uses the routed payload ABI.
    routed: bool,
    /// Whether current-tag port values use generated typed tables.
    direct_ports: bool,
    /// Ports whose backing stores a route lease.
    routed_ports: BTreeSet<PortIndex>,
    /// Maximum number of commands in one callback journal.
    commands: usize,
    /// Number of concrete payload slots in the worker pool.
    payloads: usize,
    /// Types and constructor bounds for the reactor state factories.
    factories: FactoryTypes,
    /// Generated state field names in reactor index order.
    state_fields: Vec<syn::Ident>,
    /// Lease storage parameter declaration for routed payload types.
    parameters: Option<TokenStream>,
    /// Lease storage argument for routed payload types.
    type_arguments: Option<TokenStream>,
    /// Concrete payload type in an unmaterialized callback journal.
    staged: TokenStream,
}

impl<'a> RenderContext<'a> {
    /// Derives binding types and storage choices from the compiled Enclave.
    fn new(
        image: &'a OwnedEnclaveImage,
        exports: &'a BTreeMap<ImplementationId, PayloadExports>,
        options: &PortableOptions,
        capacities: LocalCapacityImage,
        hosted: bool,
    ) -> Self {
        let routed = !image.routes().is_empty();
        let direct_ports = !routed
            && !image.ports().is_empty()
            && image.modes().is_empty()
            && capacities.active_invocations == 1
            && image
                .reactions()
                .values()
                .all(|reaction| !reaction.external_effect())
            && !image.actions().values().any(super::input::physical_action);
        let parameters = routed.then(|| quote!(<L: runtime::storage::LeaseStorage>));
        let type_arguments = routed.then(|| quote!(<L>));
        let staged = if routed {
            quote!(StagedPayload)
        } else {
            quote!(Payload)
        };
        let routed_ports = image
            .routes()
            .values()
            .map(|route| route.local_port())
            .collect();
        let state_fields = image
            .reactors()
            .keys()
            .map(|key| format_ident!("s{}", key.as_u32()))
            .collect::<Vec<_>>();

        Self {
            image,
            exports,
            hosted,
            routed,
            direct_ports,
            routed_ports,
            commands: capacities.commands_per_invocation as usize,
            payloads: options.payload_slots as usize,
            factories: factory_types(image, exports),
            state_fields,
            parameters,
            type_arguments,
            staged,
        }
    }

    /// Resolves a binding slot to its exported Rust path.
    fn path(&self, slot: BindingSlotIndex) -> TokenStream {
        local_path(self.image, self.exports, slot)
    }
}

/// Use one local alias per typed slot so the generated frame, lease and input
/// signatures all refer to the same target projection.
pub(super) fn local_path(
    image: &OwnedEnclaveImage,
    exports: &BTreeMap<ImplementationId, PayloadExports>,
    slot: BindingSlotIndex,
) -> TokenStream {
    let binding = image
        .required_bindings()
        .get(slot)
        .expect("checked binding");
    let export = &exports[binding.implementation()];
    if export.authored.is_some()
        && matches!(binding.kind(), BindingKind::Port | BindingKind::Action)
    {
        let name = format_ident!("PayloadValue{}", slot.as_u32());
        quote!(#name)
    } else {
        super::binding_path(export, binding)
    }
}

/// Names an explicit source pool from its component and descriptor port paths, independent of dense port numbering.
pub(super) fn source_pool_field(image: &OwnedEnclaveImage, port: PortIndex) -> syn::Ident {
    let binding = image
        .required_bindings()
        .get(image.ports()[port].binding())
        .expect("checked source port");
    let component = direct_binding_symbol(BindingKind::Port, binding.component().path());
    let symbol = binding.symbol();
    format_ident!(
        "{}__{}",
        component.strip_prefix("port_").expect("port prefix"),
        symbol.strip_prefix("port_").expect("port prefix")
    )
}

/// Outbound bindings acquire a concrete publisher type when their routes are attached.
pub(super) fn binding_generics(
    image: &OwnedEnclaveImage,
    publisher: TokenStream,
) -> (TokenStream, TokenStream) {
    if image.routes().is_empty() {
        return (TokenStream::new(), TokenStream::new());
    }
    let lease = quote!(L: runtime::storage::LeaseStorage);
    if image
        .routes()
        .values()
        .any(|route| route.direction() == RouteDirection::Outbound)
    {
        (quote!(<#lease, #publisher>), quote!(<L, R>))
    } else {
        (quote!(<#lease>), quote!(<L>))
    }
}

/// Borrows the state and direct port storage passed to the generated callback dispatcher.
fn callback_borrows(context: &RenderContext<'_>) -> (TokenStream, Option<TokenStream>) {
    let direct_ports = context.direct_ports;
    let state_borrow = if direct_ports {
        quote!(&mut self.states.authored)
    } else {
        quote!(&mut self.states)
    };
    let current_borrow = direct_ports.then(|| quote!(Some(&self.states.current),));
    (state_borrow, current_borrow)
}

/// Render concrete callback bindings without type erasure or generic payload implementations.
pub(super) fn render(
    image: &OwnedEnclaveImage,
    exports: &BTreeMap<ImplementationId, PayloadExports>,
    options: &PortableOptions,
    capacities: LocalCapacityImage,
    hosted: bool,
) -> anyhow::Result<TokenStream> {
    let context = RenderContext::new(image, exports, options, capacities, hosted);
    let slots = image.ports().values().map(|port| port.binding()).chain(
        image
            .actions()
            .values()
            .filter_map(|action| action.binding()),
    );
    let aliases = slots.filter_map(|slot| {
        let binding = image.required_bindings().get(slot)?;
        let export = &exports[binding.implementation()];
        export.authored.as_ref()?;
        let name = context.path(slot);
        let ty = super::binding_path(export, binding);
        Some(quote!(#[doc = "Concrete payload selected by the authored field."] pub(crate) type #name = #ty;))
    });
    let tables = PortTables::new(&context);
    let payloads = payloads::render(&context);
    let states = states::render(
        &context,
        payloads.outbound,
        super::runner::routed_checks(image, exports)?,
    );
    let callbacks = callbacks::render(&context, &tables, payloads.variant_count)?;

    let storage = render_storage(&context, &tables, &states.state_owner, payloads.outbound);
    let methods = render_application_impl(&context, &payloads, &states, &callbacks);
    let driver = render_driver_impl(
        &context,
        &tables,
        &payloads,
        callbacks.direct_input_hooks.as_ref(),
    );
    let state_types = states.definitions;
    let frames = callbacks.frames;
    let payload_types = payloads.definitions;
    let resources = states.resources;
    Ok(
        quote! { #(#aliases)* #state_types #frames #payload_types #storage #resources #methods #driver },
    )
}

/// Emits the binding owner and its concrete storage types.
fn render_storage(
    context: &RenderContext<'_>,
    tables: &PortTables,
    state_owner: &TokenStream,
    outbound: bool,
) -> TokenStream {
    let RenderContext {
        direct_ports,
        type_arguments,
        staged,
        payloads,
        commands,
        ..
    } = context;
    let current_type = tables.current_type(*direct_ports);
    let measured_payload = if *direct_ports {
        quote!((Pool, CurrentPorts))
    } else {
        quote!(Pool #type_arguments)
    };
    let (binding_parameters, _) = binding_generics(context.image, quote!(R = ()));
    let route_field = outbound.then(|| quote!(routes: R,));
    let lease_field = outbound.then(|| quote!(leases: LeasePools<L>,));
    quote! {
        #[allow(dead_code)]
        type MeasuredPayloadStorage #type_arguments = #measured_payload;
        #current_type
        /// Concrete callback owner. Destruction occurs outside scheduler mutation.
        pub struct ApplicationBindings #binding_parameters {
            #route_field
            #lease_field
            /// Independently owned application states.
            states: #state_owner,
            storage: runtime::execution::driver::CallbackStorage<Payload #type_arguments, #staged, #payloads, #commands>,
        }
    }
}

/// Emits construction, frame borrowing, and result adaptation methods.
fn render_application_impl(
    context: &RenderContext<'_>,
    payloads: &payloads::Payloads,
    states: &states::States,
    callbacks: &callbacks::Callbacks,
) -> TokenStream {
    let default_constructor = &states.default_constructor;
    let call_at = &callbacks.call_at;
    let own = &payloads.own;
    let session_arguments = context.routed.then(|| quote!(, L));
    let (parameters, type_arguments) = binding_generics(context.image, quote!(R));
    quote! {
        impl #parameters ApplicationBindings #type_arguments {
            #default_constructor
            #own
            #call_at

            /// Splits reactor state and shares typed inputs for a set of issued tickets.
            pub fn borrow_invocations(&mut self) -> InvocationSession<'_ #session_arguments> {
                InvocationSession { borrows: self.states.split(), pool: &self.storage.pool }
            }
        }
    }
}

/// Emits the generated implementation of the runtime driver bindings.
fn render_driver_impl(
    context: &RenderContext<'_>,
    tables: &PortTables,
    payloads: &payloads::Payloads,
    direct_input_hooks: Option<&TokenStream>,
) -> TokenStream {
    let convert = &payloads.convert;
    let (parameters, type_arguments) = binding_generics(
        context.image,
        quote!(R: runtime::sched::routes::RoutePublisher<Payload<L>>),
    );
    let session_arguments = context.routed.then(|| quote!(, L));
    let publish = payloads.outbound.then(|| quote! {
        fn publish_route<S: runtime::storage::scheduler::SchedulerStorage, E: runtime::sched::effects::EffectPolicy<Permits = ()>, C: runtime::execution::timing::Clock>(&mut self, ticket: runtime::sched::routes::RoutePublication, machine: &runtime::sched::machine::Machine<'_, S, E>, clock: &mut C) -> Result<(), runtime::error::ExecutionError> {
            self.routes.publish(ticket, |port| {
                self.storage.pool.get(machine.port_value(port).ok_or(runtime::error::ExecutionError::Invocation)?)
            }, clock)
        }
    });
    let (state_borrow, current_borrow) = callback_borrows(context);
    let direct_release = tables.release(context.direct_ports);
    let typed_publication = tables.publication(context);
    quote! {
        impl #parameters runtime::execution::driver::FrameBindings for ApplicationBindings #type_arguments {
            type Journal = InvocationJournal;
            type Frame<'a> = InvocationFrame<'a> where Self: 'a;
            type Session<'a> = InvocationSession<'a #session_arguments> where Self: 'a;

            fn frame_session(&mut self) -> Self::Session<'_> {
                self.borrow_invocations()
            }

            fn frame_result<'a>(&'a mut self, journal: Option<&'a mut Self::Journal>) -> impl runtime::execution::driver::CallbackResult + 'a {
                runtime::execution::driver::staged_result(
                    journal.unwrap_or(&mut self.storage.staging),
                    &mut self.storage.pool, &mut self.storage.commands, #convert,
                )
            }
        }

        impl #parameters runtime::execution::driver::Bindings<()> for ApplicationBindings #type_arguments {
            fn invoke<S: runtime::storage::scheduler::SchedulerStorage, E: runtime::sched::effects::EffectPolicy<Permits = ()>>(&mut self, selected: ReactionIndex, invocation: runtime::execution::driver::CallbackAccess<'_, ()>, machine: &runtime::sched::machine::Machine<'_, S, E>) -> runtime::execution::invocation::CallbackOutcome {
                self.storage.invoke(#convert, |pool, staging| {
                    Self::call_at::<false, _, _>(#state_borrow, #current_borrow pool, staging, (selected, invocation.tag()), machine, &mut |_| {}).unwrap_or(runtime::execution::invocation::CallbackOutcome::INVALID_CALLBACK)
                })
            }
            fn stage_result<S: runtime::storage::scheduler::SchedulerStorage, E: runtime::sched::effects::EffectPolicy<Permits = ()>>(
                &mut self,
                selected: ReactionIndex,
                access: runtime::execution::driver::CallbackAccess<'_, ()>,
                machine: &runtime::sched::machine::Machine<'_, S, E>,
                mut reject: impl FnMut(runtime::error::ExecutionError),
            ) -> runtime::execution::invocation::CallbackOutcome {
                Self::call_at::<false, _, _>(#state_borrow, #current_borrow &self.storage.pool, &mut self.storage.staging, (selected, access.tag()), machine, &mut reject).unwrap_or(runtime::execution::invocation::CallbackOutcome::INVALID_CALLBACK)
            }
            fn result(&mut self) -> impl runtime::execution::driver::CallbackResult + '_ {
                runtime::execution::driver::FrameBindings::frame_result(self, None)
            }
            #publish
            #direct_input_hooks
            #typed_publication
            fn commands(&mut self) -> &mut [Option<runtime::execution::invocation::Command>] { self.storage.commands.commands() }
            fn release(&mut self, payload: runtime::storage::PayloadHandle) {
                #direct_release
                self.storage.pool.release(payload).expect("invalid payload release");
            }
        }
    }
}
