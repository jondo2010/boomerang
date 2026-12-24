//! Member-local storage and typed wire endpoints for a central RTI deployment.
//!
//! Construction reserves backing without installing remote authority. These parts do
//! not implement local deployment registration or start any scheduler.

use super::{deployment, indices};
use crate::PayloadExports;
use boomerang_builder::compiler::{
    FederateSlice, ImplementationId, OwnedCompiledDeployment, OwnedEnclaveImage,
};
use boomerang_runtime_types::image::*;
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use std::collections::BTreeMap;

/// Resolve each local port against the authoritative RTI projection by stable boundary identity.
pub(super) fn enclave(
    deployment: &OwnedCompiledDeployment,
    slice: &FederateSlice<'_>,
    image: &OwnedEnclaveImage,
    exports: &BTreeMap<ImplementationId, PayloadExports>,
) -> anyhow::Result<(TokenStream, TokenStream)> {
    let mut network = Vec::new();
    let mut endpoints = Vec::new();
    deployment.with_coordination(|projection| -> anyhow::Result<()> {
        let CoordinationProjection::CentralRti(rti) = projection else {
            anyhow::bail!("distributed member requires central RTI coordination");
        };
        for (local, row) in image.routes().iter() {
            let boundary = row.boundary_identity().to_canonical_string();
            let Some((wire, route)) = rti
                .routes()
                .iter()
                .find(|(key, _)| rti.route_boundary(*key).as_str() == boundary.as_str())
            else {
                // A route wholly within this member has no network codec.
                // The registry checks the paired local endpoint.
                continue;
            };
            let owner = match row.direction() {
                RouteDirection::Outbound => route.source(),
                RouteDirection::Inbound => route.target(),
            };
            anyhow::ensure!(
                owner == slice.federate() && route.delay_nanos() == row.delay_nanos(),
                "inconsistent RTI endpoint for {boundary}"
            );
            let ty = deployment::port_type(image, row.local_port(), exports);
            network.push(local);
            endpoints.push(endpoint(local, wire, row.local_port(), row.direction(), ty));
        }
        Ok(())
    })?;
    let routed = !image.routes().is_empty();
    let parameters = routed.then(|| quote!(<L: runtime::storage::LeaseStorage>));
    let args = routed.then(|| quote!(<L>));
    let outbound = image
        .routes()
        .values()
        .any(|row| row.direction() == RouteDirection::Outbound);
    let attach = outbound.then(|| quote! {
        impl<L: runtime::storage::LeaseStorage, R> runtime::sched::routes::PublisherBinding for ApplicationBindings<L, R> {
            type Publisher = R;

            fn publisher_mut(&mut self) -> &mut R {
                &mut self.routes
            }
        }

        impl<L: runtime::storage::LeaseStorage> ApplicationBindings<L> {
            /// Attach a platform publisher to the initialized source without copying payloads.
            pub fn with_publisher<R: runtime::sched::routes::RoutePublisher<Payload<L>>>(self, routes: R) -> ApplicationBindings<L, R> {
                ApplicationBindings { routes, leases: self.leases, states: self.states, storage: self.storage }
            }
        }
    });
    let registry = deployment::registry(image, slice, exports, &network)?;
    let resources = quote! {
        #(#endpoints)*
        #attach
        /// Validated scheduler, admission and callback storage before distributed startup.
        pub struct Resources #parameters {
            /// Retained machine and admission gate for this Enclave.
            pub execution: runtime::execution::application::DefinedResources<Definition #args>,
            /// Payload and command storage before state construction.
            pub bindings: BindingResources #args,
        }
        impl #parameters Resources #args {
            pub(super) fn prepare(profile: runtime::execution::setup::ExecutionProfile) -> Result<Self, runtime::error::SetupError<'static>> {
                Ok(Self {
                    execution: runtime::execution::application::DefinedResources::prepare(profile)?,
                    bindings: BindingResources::prepare(profile.epoch).map_err(|_| runtime::error::SetupError::Capacity { resource: "member bindings" })?,
                })
            }
        }
    };
    Ok((resources, registry))
}

/// Bind the local route key and the independent wire key to the authored payload type.
fn endpoint(
    local: RouteIndex,
    wire: RtiRouteIndex,
    port: PortIndex,
    direction: RouteDirection,
    ty: TokenStream,
) -> TokenStream {
    let module = format_ident!("route_{}", local.as_u32());
    let inbound = format_ident!("R{}", local.as_u32());
    let variant = format_ident!("P{}", port.as_u32());
    let port = indices::port(port);
    let local = indices::route(local);
    let wire = wire.as_u32();
    let operation = match direction {
        RouteDirection::Outbound => quote! {
            /// Resolve the retained output lease for this endpoint.
            #[allow(unreachable_patterns)]
            pub fn value<L: super::runtime::storage::LeaseStorage>(port: super::PortIndex, payload: &super::Payload<L>) -> Option<&Value> {
                match (port, payload) {
                    (#port, super::Payload::#variant(lease)) => Some(lease.as_ref()),
                    _ => None,
                }
            }
            /// Encode the outbound value into caller-owned bytes.
            pub fn encode(value: &Value, output: &mut [u8]) -> Result<usize, PayloadError> {
                Codec::encode(value, output)
            }
        },
        RouteDirection::Inbound => quote! {
            /// Move a decoded value into the destination's lease pool.
            pub fn ingress<L: super::runtime::storage::LeaseStorage>(pool: &L::Pool<Value>, value: Value) -> Result<super::IngressValue<L>, super::runtime::error::ExecutionError> {
                L::insert(pool, value).map(super::IngressValue::#inbound).map_err(|(error, _)| error)
            }
            /// Decode one canonical inbound value before admission.
            pub fn decode(bytes: &[u8], scratch: &mut [u8]) -> Result<Value, PayloadError> {
                Codec::decode(bytes, scratch)
            }
        },
    };
    quote! {
        /// Typed endpoint for this Enclave's compiled boundary.
        pub mod #module {
            use super::keys;
            use ::boomerang_runtime_types::image::{RouteIndex, RtiRouteIndex};
            use ::boomerang_federated::wire::{PayloadCodec, PayloadError};
            /// Local scheduler route key.
            pub const LOCAL: RouteIndex = #local;
            /// Deployment-wide channel route key.
            pub const WIRE: RtiRouteIndex = RtiRouteIndex::new(#wire);
            /// The selected component's port type.
            pub type Value = #ty;
            type Codec = super::super::WirePayloadCodec<Value>;
            #operation
        }
    }
}

/// Retain only the selected member's resources. No peer scheduler images are required.
pub(super) fn member(slice: &FederateSlice<'_>, payload_slots: u32) -> TokenStream {
    let key = slice.federate().as_u32();
    let enclaves = slice
        .enclaves()
        .iter()
        .map(|image| image.id().to_canonical_string());
    let mut fields = Vec::new();
    let mut initializers = Vec::new();
    for image in slice.enclaves() {
        let module = deployment::name(image);
        let args = (!image.routes().is_empty()).then(|| quote!(<L>));
        fields.push(
            quote!(#[doc = "Selected Enclave storage."] pub #module: #module::Resources #args),
        );
        initializers.push(quote!(#module: #module::Resources::prepare(profile)?));
    }
    let routed = slice
        .enclaves()
        .iter()
        .any(|image| !image.routes().is_empty());
    let capacity = routed.then(|| {
        quote! {
            if L::CAPACITY < PAYLOAD_SLOTS {
                return Err(SetupError::Capacity { resource: "route payload leases" });
            }
        }
    });
    quote! {
        /// Selected member of the shared coordination roster.
        pub const MEMBER: ::boomerang_runtime_types::image::FederateIndex =
            ::boomerang_runtime_types::image::FederateIndex::new(#key);
        /// Canonical Enclave identities in this member's scheduler order.
        pub const ENCLAVES: &[&str] = &[#(#enclaves),*];
        /// Minimum lease capacity selected by the compiler for routed values.
        pub const PAYLOAD_SLOTS: usize = #payload_slots as usize;
        /// Resources retained until a distributed participant installs authority.
        pub struct FederateParts<L: ::boomerang_runtime::storage::LeaseStorage> {
            #(#fields,)*
            marker: core::marker::PhantomData<L>,
        }
        impl<L: ::boomerang_runtime::storage::LeaseStorage> FederateParts<L> {
            /// Validate the coordination projection and construct bounded backing without running reactors.
            pub fn prepare(profile: ::boomerang_runtime::execution::setup::ExecutionProfile)
                -> Result<Self, ::boomerang_runtime::error::SetupError<'static>> {
                use ::boomerang_runtime::error::SetupError;
                ::boomerang_runtime_types::image::RtiImageView::new(COORDINATION_IMAGE, COORDINATION_MEMBERS)
                    .map_err(SetupError::Image)?;
                #capacity
                Ok(Self { #(#initializers,)* marker: core::marker::PhantomData })
            }
        }
    }
}
