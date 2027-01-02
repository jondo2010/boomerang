//! Concrete application wiring for the hosted runner. No scheduler or protocol loop is generated.

use super::{deployment, indices};
use crate::PayloadExports;
use boomerang_builder::compiler::{FederateSlice, ImplementationId, OwnedCompiledDeployment};
use boomerang_runtime_types::image::{
    CoordinationProjection, EnclaveImageView, RouteDirection, TimingDomain,
};
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use std::collections::{BTreeMap, BTreeSet};

/// Validate the entire placement before generating any selected member.
pub(crate) fn hosted(
    image: &OwnedCompiledDeployment,
    slice: &FederateSlice<'_>,
    exports: &BTreeMap<ImplementationId, PayloadExports>,
) -> anyhow::Result<TokenStream> {
    let network = validate(image)?;
    let order = local_order(slice, &network)?;
    let mut prepare = Vec::new();
    let mut register = Vec::new();
    for &index in &order {
        let enclave = &slice.enclaves()[index];
        let module = deployment::name(enclave);
        let initial = match enclave.with_view(first_release)? {
            Some(ns) => quote!(Some(::boomerang_runtime::time::Tag::new(
                ::core::time::Duration::from_nanos(#ns), 0
            ))),
            None => quote!(None),
        };
        let mut inputs = Vec::new();
        let mut outputs = Vec::new();
        let epoch = quote!(self.#module.execution.profile().epoch);
        for (key, row) in enclave.routes().iter() {
            if !network.contains(&row.boundary_identity().to_canonical_string()) {
                let (peer, peer_key, _) = deployment::peer(slice, row)?;
                let peer = deployment::name(peer);
                if row.direction() == RouteDirection::Inbound {
                    let input = format_ident!("local_{}_{}", module, key.as_u32());
                    inputs.push(quote!(#input));
                    continue;
                }
                let input = format_ident!("local_{}_{}", peer, peer_key.as_u32());
                let output = format_ident!("output_{}_{}", index, key.as_u32());
                let source = indices::route(key);
                let target = indices::route(peer_key);
                let port = indices::port(row.local_port());
                let variant = format_ident!("P{}", row.local_port().as_u32());
                let inbound = format_ident!("R{}", peer_key.as_u32());
                let ty = deployment::port_type(enclave, row.local_port(), exports);
                prepare.push(quote! {
                    let (#output, #input) = ::boomerang_hosted::federated::local_route(
                        #module::#source, #peer::#target, |port, payload: &#module::Payload<L>| {
                            let (#module::#port, #module::Payload::#variant(value)) = (port, payload) else {
                                return Err(::boomerang_runtime::error::ExecutionError::Invocation);
                            };
                            Ok(#peer::IngressValue::<L>::#inbound(L::retain::<#ty>(value)?))
                        }
                    );
                });
                outputs.push(quote!(#output));
                continue;
            }
            let route = format_ident!("route_{}", key.as_u32());
            let endpoint = quote!(#module::#route);
            match row.direction() {
                RouteDirection::Outbound => outputs.push(quote! {
                    ::boomerang_hosted::federated::Output::new(
                        #endpoint::LOCAL, #endpoint::WIRE, |port, payload, bytes| {
                            let value = #endpoint::value::<L>(port, payload)
                                .ok_or(::boomerang_runtime::error::ExecutionError::Invocation)?;
                            Ok(#endpoint::encode(value, bytes)?)
                        }
                    )
                }),
                RouteDirection::Inbound => {
                    let pool = format_ident!("input_{}_{}", index, key.as_u32());
                    prepare.push(quote!(let #pool = L::create_pool::<#endpoint::Value>(#epoch)?;));
                    inputs.push(quote! {
                        ::boomerang_hosted::federated::Input::new(
                            #endpoint::LOCAL, #endpoint::WIRE, move |bytes, scratch| {
                                let value = #endpoint::decode(bytes, scratch)?;
                                Ok(#endpoint::ingress::<L>(&#pool, value)?)
                            }
                        )
                    });
                }
            }
        }
        let attach = if outputs.is_empty() {
            quote! {
                session.destination(parts.execution, #initial, vec![#(#inputs),*],
                    move |context| parts.bindings.try_initialize(context, Default::default()))?;
            }
        } else {
            let pools = format_ident!("outputs_{}", index);
            prepare.push(quote!(let #pools = #module::LeasePools::<L>::prepare(#epoch)?;));
            quote! {
                session.source(parts.execution, #initial, vec![#(#inputs),*], vec![#(#outputs),*],
                    move |context, publisher| parts.bindings.try_initialize(context, Default::default(), #pools)
                        .map(|bindings| bindings.with_publisher(publisher)))?;
            }
        };
        register.push(quote! {
            let parts = self.#module;
            #attach
        });
    }
    Ok(quote! {
        /// Hosted member with a native lease pool sized by the compiled deployment.
        pub type HostedParts = FederateParts<::boomerang_hosted::NativeLeaseStorage<PAYLOAD_SLOTS>>;

        impl ::boomerang_hosted::federated::PrepareFederate for HostedParts {
            fn prepare(profile: ::boomerang_runtime::execution::setup::ExecutionProfile)
                -> Result<Self, ::boomerang_runtime::error::SetupError<'static>> {
                Self::prepare(profile)
            }
        }

        impl<L: ::boomerang_runtime::storage::LeasePoolFactory> ::boomerang_hosted::federated::PreparedFederate for FederateParts<L> {
            const MEMBER: ::boomerang_runtime_types::image::FederateIndex = MEMBER;
            const ENCLAVES: &'static [&'static str] = &[#(ENCLAVES[#order]),*];
            fn contract() -> ::boomerang_hosted::federated::WireContract<'static> { wire_contract() }
            fn initialize(self, session: &mut ::boomerang_hosted::federated::Session<'_>)
                -> Result<(), ::boomerang_hosted::federated::FederateError> {
                #(#prepare)*
                #(#register)*
                Ok(())
            }
        }
    })
}

/// Only immediate local routes constrain execution order within a tag.
fn local_order(
    slice: &FederateSlice<'_>,
    network: &BTreeSet<String>,
) -> anyhow::Result<Vec<usize>> {
    let mut order = Vec::new();
    let mut pending = BTreeMap::new();
    for (index, enclave) in slice.enclaves().iter().enumerate() {
        let mut sources = BTreeSet::new();
        for route in enclave.routes().values() {
            if route.direction() == RouteDirection::Inbound
                && route.delay_nanos() == 0
                && !network.contains(&route.boundary_identity().to_canonical_string())
            {
                sources.insert(deployment::peer(slice, route)?.0.id());
            }
        }
        pending.insert(index, sources);
    }
    while !pending.is_empty() {
        let Some((&index, _)) = pending.iter().find(|(_, sources)| sources.is_empty()) else {
            anyhow::bail!("hosted execution requires acyclic zero-delay local routes");
        };
        pending.remove(&index);
        order.push(index);
        for sources in pending.values_mut() {
            sources.remove(slice.enclaves()[index].id());
        }
    }
    Ok(order)
}

/// Return the boundaries that require network codecs across the deployment.
fn validate(image: &OwnedCompiledDeployment) -> anyhow::Result<BTreeSet<String>> {
    image.with_coordination(|projection| {
        let CoordinationProjection::CentralRti(rti) = projection else {
            anyhow::bail!("hosted Federates require central RTI coordination");
        };
        let network = rti
            .routes()
            .keys()
            .map(|key| rti.route_boundary(key).as_str().to_owned())
            .collect::<BTreeSet<_>>();
        for enclave in image.enclaves().values() {
            let routes = enclave.routes();
            anyhow::ensure!(
                !routes.is_empty(),
                "hosted Enclave {} requires a route",
                enclave.id()
            );
            for route in routes.values() {
                let boundary = route.boundary_identity().to_canonical_string();
                anyhow::ensure!(
                    route.timing_domain() == TimingDomain::Logical,
                    "hosted route {boundary} requires a logical connection"
                );
            }
        }
        Ok(network)
    })
}

/// Find the first potential reaction before the RTI grants any scheduler turns.
/// Synthetic startup actions without triggers produce no reaction to retire.
/// Scope flags are still uninitialized at registration, so follow the compiled initial modes.
fn first_release(image: EnclaveImageView<'_>) -> Option<u64> {
    image
        .startup_actions()
        .iter()
        .chain(image.timer_startup_actions())
        .filter_map(|start| {
            if image.action_triggers(start.action()).is_empty() {
                return None;
            }
            let mut scope = Some(image.actions()[start.action()].scope());
            while let Some(key) = scope {
                let row = &image.scopes()[key];
                if let Some(mode) = row.mode() {
                    if image.reactors()[image.modes()[mode].reactor()].initial_mode() != Some(mode)
                    {
                        return None;
                    }
                }
                scope = row.parent();
            }
            Some(start.logical_delay_nanos())
        })
        .min()
}
