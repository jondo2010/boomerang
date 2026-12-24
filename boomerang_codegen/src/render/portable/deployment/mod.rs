//! Route type evidence and typed publishers for the Enclaves selected in one local Federate.
//!
//! Each publisher sends source-port leases to the concrete peers selected by the compiled topology.
//! Generated route attachment obtains prepared destination gates and signals through the platform's shared `RouteResolver` implementation.
//! Publishers retain those concrete handles after startup; publication performs no resolver lookup.
//! The sibling `construction` renderer emits resource preparation and state initialization across platform startup barriers.
//! This renderer emits no synchronization, thread startup, or worker execution loop.

mod publishers;

pub(super) use publishers::publishers;

use super::indices;
use crate::PayloadExports;
use boomerang_builder::compiler::{
    direct_binding_symbol, FederateSlice, ImplementationId, OwnedEnclaveImage, OwnedRouteImage,
};
use boomerang_runtime_types::image::*;
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use std::collections::BTreeMap;

/// Returns a stable, escaped Rust name for an Enclave's generated module and prepared field.
pub(super) fn name(image: &OwnedEnclaveImage) -> syn::Ident {
    let symbol = direct_binding_symbol(BindingKind::StateInitializer, image.id().path());
    let stem = symbol.strip_prefix("state_").expect("state prefix");
    if !matches!(
        stem,
        "DeploymentParts" | "DeploymentInputs" | "StateFactories"
    ) {
        if let Ok(name) = syn::parse_str::<syn::Ident>(stem) {
            return name;
        }
    }
    // Stable symbol escaping never emits adjacent underscores, so this prefix cannot collide with an authored name.
    format_ident!("enclave__{stem}")
}

/// Resolves the authored concrete Rust type for a canonical port.
pub(super) fn port_type(
    image: &OwnedEnclaveImage,
    port: PortIndex,
    exports: &BTreeMap<ImplementationId, PayloadExports>,
) -> TokenStream {
    let binding = image
        .required_bindings()
        .get(image.ports()[port].binding())
        .expect("checked port binding");
    super::binding_path(&exports[binding.implementation()], binding)
}

/// Bind network routes to the RTI projection and local routes to the exact peer image.
pub(super) fn registry(
    image: &OwnedEnclaveImage,
    slice: &FederateSlice<'_>,
    exports: &BTreeMap<ImplementationId, PayloadExports>,
    network: &[RouteIndex],
) -> anyhow::Result<TokenStream> {
    let mut cases = Vec::new();
    for (route, row) in image.routes().iter() {
        if network.contains(&route) {
            let module = format_ident!("route_{}", route.as_u32());
            cases.push(
                quote!(#module::LOCAL => runtime::sched::routes::RouteBinding::network(
                    &super::COORDINATION_IMAGE, super::MEMBER, #module::WIRE
                )),
            );
            continue;
        }
        let (peer, peer_key, peer_row) = peer(slice, row)?;
        let module = name(peer);
        let local_type = port_type(image, row.local_port(), exports);
        let peer_type = port_type(peer, peer_row.local_port(), exports);
        let (source, destination) = if row.direction() == RouteDirection::Outbound {
            (local_type, peer_type)
        } else {
            (peer_type, local_type)
        };
        let route = indices::route(route);
        let peer_key = indices::route(peer_key);
        cases.push(quote!(#route => runtime::sched::routes::RouteBinding::new::<L::Lease<#source>, L::Lease<#destination>>(super::#module::E0_SCHEDULE.enclave(), super::#module::#peer_key)));
    }
    Ok(if cases.is_empty() {
        TokenStream::new()
    } else {
        quote! {
            fn route(&self, route: RouteIndex) -> Option<runtime::sched::routes::RouteBinding<'_>> {
                match route { #(#cases,)* _ => None }
            }
        }
    })
}

/// Finds the unique opposite half already validated by canonical local lowering.
pub(super) fn peer<'a>(
    slice: &'a FederateSlice<'_>,
    row: &OwnedRouteImage,
) -> anyhow::Result<(&'a OwnedEnclaveImage, RouteIndex, &'a OwnedRouteImage)> {
    let mut candidates = slice.enclaves().iter().flat_map(|image| {
        image.routes().iter().filter_map(move |(key, candidate)| {
            (candidate.boundary_identity() == row.boundary_identity()
                && candidate.direction() != row.direction())
            .then_some((image, key, candidate))
        })
    });
    let result = candidates.next().ok_or_else(|| {
        anyhow::anyhow!(
            "local route '{}' has no paired endpoint",
            row.boundary_identity()
        )
    })?;
    anyhow::ensure!(
        candidates.next().is_none(),
        "local route '{}' has multiple paired endpoints",
        row.boundary_identity()
    );
    Ok(result)
}
