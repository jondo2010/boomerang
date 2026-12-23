//! Attach compiled peers and dispatch outbound publications through their typed gates.
use super::{indices, name, peer, port_type};
use crate::PayloadExports;
use boomerang_builder::compiler::{
    FederateSlice, ImplementationId, OwnedEnclaveImage, OwnedRouteImage,
};
use boomerang_runtime_types::image::{RouteDirection, RouteIndex};
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use std::collections::BTreeMap;

/// Emits the peer attachments and route dispatch for this Enclave.
pub(in crate::render::portable) fn publishers(
    image: &OwnedEnclaveImage,
    slice: &FederateSlice<'_>,
    exports: &BTreeMap<ImplementationId, PayloadExports>,
) -> anyhow::Result<TokenStream> {
    let mut routes = Vec::new();
    for (key, row) in image.routes().iter() {
        if row.direction() == RouteDirection::Outbound {
            routes.push(Publisher::resolve(key, row, slice, exports)?);
        }
    }
    if routes.is_empty() {
        return Ok(TokenStream::new());
    }
    let attachment = route_attachment(&routes);
    let bindings = routed_bindings(&routes);
    Ok(quote!(#attachment #bindings))
}

/// Names and type evidence for one outbound route.
struct Publisher {
    /// Generated module of the destination enclave.
    module: syn::Ident,
    /// Type parameter for the destination ingress gate.
    parameter: syn::Ident,
    /// Field that holds this route's gate and failure signal.
    field: syn::Ident,
    /// Boundary and destination details for the generated field.
    field_doc: String,
    /// Match arm that retains the payload and delivers the route ticket.
    publication: TokenStream,
}

impl Publisher {
    /// Resolve the peer route and generate its typed delivery expression.
    fn resolve(
        key: RouteIndex,
        row: &OwnedRouteImage,
        slice: &FederateSlice<'_>,
        exports: &BTreeMap<ImplementationId, PayloadExports>,
    ) -> anyhow::Result<Self> {
        let (peer, peer_key, peer_row) = peer(slice, row)?;
        let module = name(peer);
        let field = format_ident!("r{}", key.as_u32());
        let parameter = format_ident!("G{}", key.as_u32());
        let port = format_ident!("P{}", row.local_port().as_u32());
        let inbound = format_ident!("R{}", peer_key.as_u32());
        let ty = port_type(peer, peer_row.local_port(), exports);
        let field_doc = format!(
            "Destination gate and signal for boundary `{}` to Enclave `{}`, inbound route `{}`.",
            row.boundary_identity(),
            peer.id(),
            peer_key.as_u32(),
        );
        let key = indices::route(key);
        let peer_key = indices::route(peer_key);
        let publication = quote! {
            #key => {
                let (gate, signal) = &mut self.#field;
                ticket.deliver(gate, signal, super::#module::#peer_key, clock, |port| {
                    let Payload::#port(value) = current(port)? else { return Err(runtime::error::ExecutionError::Invocation); };
                    Ok(super::#module::IngressValue::#inbound(L::retain::<#ty>(value)?))
                })
            }
        };
        Ok(Self {
            module,
            parameter,
            field,
            field_doc,
            publication,
        })
    }
}

/// Generate the route fields and their attachment to destination gates.
fn route_attachment(routes: &[Publisher]) -> TokenStream {
    let parameters = routes
        .iter()
        .map(|route| &route.parameter)
        .collect::<Vec<_>>();
    let fields = routes.iter().map(|route| {
        let Publisher {
            field,
            parameter,
            field_doc,
            ..
        } = route;
        quote!(#[doc = #field_doc] pub #field: (#parameter, F))
    });
    let resolved_gates = routes.iter().map(|route| {
        let module = &route.module;
        quote!(<R as runtime::execution::deployment::RouteResolver<super::#module::Definition<L>>>::Gate)
    });
    let resolver_bounds = routes.iter().map(|route| {
        let module = &route.module;
        quote!(R: runtime::execution::deployment::RouteResolver<super::#module::Definition<L>, Signal = F>)
    });
    let resolved_fields = routes.iter().map(|route| {
        let Publisher { module, field, .. } = route;
        quote!(#field: <R as runtime::execution::deployment::RouteResolver<super::#module::Definition<L>>>::resolve(resolver)?)
    });
    quote! {
        /// Concrete peer gates and signals retained by this Enclave's outbound publishers.
        /// Generated `ApplicationBindings::bind_routes` resolves these fields from the compiled topology during initialization.
        /// Low-level platform assembly can supply the fields directly through `ApplicationBindings::with_routes`.
        pub struct Routes<#(#parameters,)* F> { #(#fields,)* }
        /// Application callbacks with their compiled outbound destinations attached.
        pub type RoutedBindings<L, #(#parameters,)* F> = ApplicationBindings<L, Routes<#(#parameters,)* F>>;
        /// Routed callbacks whose concrete destination gate types come from platform resolver `R`.
        /// Generated `ApplicationBindings::bind_routes` returns this owner without retaining the resolver itself.
        pub type ResolvedBindings<L, R, F> = RoutedBindings<L, #(#resolved_gates,)* F>;
        impl<L: runtime::storage::LeaseStorage> ApplicationBindings<L> {
            /// Attaches every outbound destination selected by the compiled port connections.
            ///
            /// `resolver` supplies platform gates and signals after all destinations prepare their resources.
            /// Hosted initialization passes its `FactoryContext`; constrained adapters implement the shared `RouteResolver` trait.
            /// This method selects peers from the compiled topology without application-supplied route fields.
            /// The returned publisher retains concrete handles and performs no destination lookup during execution.
            ///
            /// # Errors
            ///
            /// Returns the resolver's error if any compiled peer is absent, unprepared, or incompatible.
            pub fn bind_routes<R, F>(self, resolver: &R) -> Result<ResolvedBindings<L, R, F>, runtime::error::ExecutionError>
            where
                R: ?Sized,
                #(#resolver_bounds,)*
                F: runtime::execution::failure::FailureSignal,
            {
                Ok(self.with_routes(Routes { #(#resolved_fields,)* }))
            }
            /// Attaches prepared `routes` without changing callback state, payload slots, or admission ownership.
            /// Low-level platform assembly supplies these fields; ordinary startup uses `Self::bind_routes`.
            pub fn with_routes<#(#parameters,)* F>(self, routes: Routes<#(#parameters,)* F>) -> RoutedBindings<L, #(#parameters,)* F> {
                ApplicationBindings { routes, leases: self.leases, states: self.states, storage: self.storage }
            }
        }
    }
}

/// Emit route dispatch with the ingress type of each destination.
fn routed_bindings(routes: &[Publisher]) -> TokenStream {
    let parameters = routes
        .iter()
        .map(|route| &route.parameter)
        .collect::<Vec<_>>();
    let bounds = routes.iter().map(|route| {
        let Publisher { module, parameter, .. } = route;
        quote!(#parameter: runtime::execution::ingress::IngressGate<Value = super::#module::IngressValue<L>>)
    });
    let arms = routes.iter().map(|route| &route.publication);
    quote! {
        impl<L: runtime::storage::LeaseStorage, #(#parameters,)* F> runtime::sched::routes::RoutePublisher<Payload<L>> for Routes<#(#parameters,)* F>
        where #(#bounds,)* F: runtime::execution::failure::FailureSignal {
            fn publish<'a, C: runtime::execution::timing::Clock>(&mut self, ticket: runtime::sched::routes::RoutePublication, current: impl FnOnce(PortIndex) -> Result<&'a Payload<L>, runtime::error::ExecutionError>, clock: &mut C) -> Result<(), runtime::error::ExecutionError> where Payload<L>: 'a {
                match ticket.route() { #(#arms,)* _ => Err(runtime::error::ExecutionError::Invocation) }
            }
        }
    }
}
