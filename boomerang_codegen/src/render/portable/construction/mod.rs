//! Whole-Enclave resource ownership, state factory selection, and phased platform construction.
//!
//! Generated parts retain the actual validated machine and empty callback storage.
//! Their shared construction traits let adapters complete backing preparation on the assigned execution context.
//! Resource preparation invokes no state factory. Initialization follows the adapter's deployment-wide resource barrier.
//! The `deployment` submodule combines those owners and emits application-wide factory and input interfaces.
//! The emitted code selects neither a native worker nor an allocator.

use super::{
    bindings::{factory_types, FactoryTypes},
    deployment::{name, peer},
};
use crate::PayloadExports;
use boomerang_builder::compiler::{
    FederateSlice, ImplementationId, OwnedEnclaveImage, OwnedRouteImage,
};
use boomerang_runtime_types::image::*;
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use std::collections::BTreeMap;

mod deployment;

/// Emits aggregate ownership and registration for `slice` with concrete payload exports from `exports`.
/// `payload_slots` sets the minimum lease capacity when the deployment contains boundary routes.
/// `composition` selects named Enclave modules instead of the standalone root namespace.
pub(super) fn parts(
    slice: &FederateSlice<'_>,
    exports: &BTreeMap<ImplementationId, PayloadExports>,
    payload_slots: u32,
    composition: bool,
) -> TokenStream {
    deployment::render(slice, exports, payload_slots, composition)
}

/// Emits one Enclave's retained resources and implementations of the shared construction phases.
/// `image` selects its local schedule; `slice` supplies compiled peers; `exports` resolves concrete authored types.
/// `composition` selects nested `Definition` or the standalone module's ingress-capable `DeploymentDefinition`.
pub(super) fn enclave_parts(
    image: &OwnedEnclaveImage,
    slice: &FederateSlice<'_>,
    exports: &BTreeMap<ImplementationId, PayloadExports>,
    composition: bool,
    capacities: LocalCapacityImage,
) -> anyhow::Result<TokenStream> {
    let definition = if composition {
        quote!(Definition)
    } else {
        quote!(DeploymentDefinition)
    };
    let factories = factory_types(image, exports);
    let routed = !image.routes().is_empty();
    let parts = prepared_parts(&definition, &factories, routed);
    let phases = construction_phases(image, slice, &definition, &factories, routed, capacities)?;
    Ok(quote!(#parts #phases))
}

/// Generate an enclave resource owner with deferred state constructors.
fn prepared_parts(definition: &TokenStream, factories: &FactoryTypes, routed: bool) -> TokenStream {
    let signatures = &factories.signatures;
    let generics = &factories.factory_generics;
    let bounds = &factories.factory_bounds;
    let lease_parameter = routed.then(|| quote!(L: runtime::storage::LeaseStorage,));
    let lease_argument = routed.then(|| quote!(L,));
    let lease_arguments = routed.then(|| quote!(<L>));
    let default_parameters = routed.then(|| quote!(<L: runtime::storage::LeaseStorage>));
    let custom_generics = (0..generics.len())
        .map(|index| format_ident!("T{index}"))
        .collect::<Vec<_>>();
    let custom_bounds = custom_generics
        .iter()
        .zip(signatures)
        .map(|(generic, ty)| quote!(#generic: FnOnce #ty));
    quote! {
        /// Validated resources and deferred state factories for this compiled Enclave.
        ///
        /// Pass the complete owner to the platform's whole-Enclave registration method.
        /// The adapter retains the existing machine and completes binding preparation before authored state initialization.
        /// `with_state_factories` replaces the authored defaults without executing either set of constructors.
        pub struct PreparedParts<#lease_parameter #(#generics = fn #signatures),*>
        where #(#bounds),* {
            /// Existing machine and admission backing; low-level platform assembly can consume this owner directly.
            pub execution_resources: runtime::execution::application::DefinedResources<#definition #lease_arguments>,
            /// Empty payload slots and command journal, retained before authored state initialization.
            pub binding_resources: BindingResources #lease_arguments,
            /// Selected authored constructors; whole-Enclave registration invokes them only after the resource barrier.
            state_factories: StateFactories<#(#generics),*>,
        }
        impl #default_parameters PreparedParts #lease_arguments {
            pub(super) fn prepare(profile: runtime::execution::setup::ExecutionProfile) -> Result<Self, runtime::error::SetupError<'static>> {
                let execution_resources = runtime::execution::application::DefinedResources::<#definition #lease_arguments>::prepare(profile)?;
                let binding_resources = BindingResources::prepare(profile.epoch).map_err(|_| runtime::error::SetupError::Capacity { resource: "binding payload slots" })?;
                Ok(Self { execution_resources, binding_resources, state_factories: Default::default() })
            }
        }
        impl<#lease_parameter #(#generics,)* #(#custom_generics),*> runtime::execution::deployment::WithStateFactories<StateFactories<#(#custom_generics),*>> for PreparedParts<#lease_argument #(#generics),*>
        where #(#bounds,)* #(#custom_bounds),* {
            type Parts = PreparedParts<#lease_argument #(#custom_generics),*>;
            /// Replaces this Enclave's authored default state factories without invoking any constructor.
            ///
            /// `factories` contains one named constructor per authored reactor instance.
            /// Registration moves these constructors to the assigned execution context.
            /// The adapter invokes them after every Enclave completes resource preparation.
            fn with_state_factories(self, factories: StateFactories<#(#custom_generics),*>) -> Self::Parts {
                PreparedParts { execution_resources: self.execution_resources, binding_resources: self.binding_resources, state_factories: factories }
            }
        }
    }
}

/// Emit separate preparation and initialization code for the enclave.
fn construction_phases(
    image: &OwnedEnclaveImage,
    slice: &FederateSlice<'_>,
    definition: &TokenStream,
    factories: &FactoryTypes,
    routed: bool,
    capacities: LocalCapacityImage,
) -> anyhow::Result<TokenStream> {
    let generics = &factories.factory_generics;
    let bounds = &factories.factory_bounds;
    let lease_parameter = routed.then(|| quote!(L: runtime::storage::LeaseStorage,));
    let lease_argument = routed.then(|| quote!(L,));
    let lease_arguments = routed.then(|| quote!(<L>));
    let outbound = image
        .routes()
        .values()
        .filter(|row| row.direction() == RouteDirection::Outbound)
        .collect::<Vec<_>>();
    let has_pools = !outbound.is_empty();
    let pool_type = has_pools.then(|| quote!(, LeasePools<L>));
    let pool_prepare = has_pools.then(|| quote!(, LeasePools::<L>::prepare(_epoch)?));
    let pool_binding = has_pools.then(|| quote!(, pools));
    let factory_bound = has_pools.then(|| quote!(L: runtime::storage::LeasePoolFactory,));
    let (signal, resolver_bounds) = resolver_requirements(slice, &outbound)?;
    let initialized_type = if has_pools {
        quote!(ResolvedBindings<L, R, #signal>)
    } else {
        quote!(ApplicationBindings #lease_arguments)
    };
    let initialize = if has_pools {
        quote!(bindings.bind_routes(_resolver))
    } else {
        quote!(Ok(bindings))
    };
    let lanes = capacities.active_invocations as usize;
    let journal = capacities.commands_per_invocation as usize;
    let registrar =
        quote!(runtime::execution::deployment::ParallelEnclaveRegistrar<Self, #lanes, #journal>);
    Ok(quote! {
        impl<#lease_parameter #(#generics),*> runtime::execution::deployment::PreparedEnclave for PreparedParts<#lease_argument #(#generics),*>
        where #factory_bound #(#bounds),* {
            type Definition = #definition #lease_arguments;
            type BindingResources = (BindingResources #lease_arguments, StateFactories<#(#generics),*>);
            type PreparedResources = (BindingResources #lease_arguments, StateFactories<#(#generics),*> #pool_type);
            fn into_parts(self) -> (runtime::execution::application::DefinedResources<Self::Definition>, Self::BindingResources) {
                (self.execution_resources, (self.binding_resources, self.state_factories))
            }
            fn prepare_bindings((binding_resources, factories): Self::BindingResources, _epoch: runtime::time::ExecutionEpoch) -> Result<Self::PreparedResources, runtime::error::ExecutionError> {
                Ok((binding_resources, factories #pool_prepare))
            }
        }
        impl<#lease_parameter R, #(#generics),*> runtime::execution::deployment::InitializeEnclave<R> for PreparedParts<#lease_argument #(#generics),*>
        where #factory_bound #resolver_bounds #(#bounds),* {
            type Bindings = #initialized_type;
            fn initialize_bindings(resources: Self::PreparedResources, initialization: &runtime::execution::application::InitializationContext, _resolver: &R) -> Result<Self::Bindings, runtime::error::ExecutionError> {
                let (binding_resources, factories #pool_binding) = resources;
                let bindings = binding_resources.try_initialize(initialization, factories #pool_binding)?;
                #initialize
            }
        }
        impl<#lease_parameter R, #(#generics),*> runtime::execution::deployment::PreparedParallelEnclave<R> for PreparedParts<#lease_argument #(#generics),*>
        where #factory_bound #(#bounds,)* R: #registrar {
            type Inputs = <R as #registrar>::Inputs;
            fn register_parallel(self, registrar: &mut R, configuration: &R::Configuration, worker_limit: u32) -> Result<Self::Inputs, R::Error> {
                <R as #registrar>::register_parallel_enclave(registrar, self, configuration, worker_limit)
            }
        }
    })
}

/// Derive resolver bounds that share one signal type across outbound peers.
fn resolver_requirements(
    slice: &FederateSlice<'_>,
    outbound: &[&OwnedRouteImage],
) -> anyhow::Result<(Option<TokenStream>, TokenStream)> {
    let mut peers = BTreeMap::new();
    for row in outbound {
        let (peer, _, _) = peer(slice, row)?;
        peers.insert(peer.id(), name(peer));
    }
    let first = peers.values().next();
    let signal = first.map(|module| quote!(<R as runtime::execution::deployment::RouteResolver<super::#module::Definition<L>>>::Signal));
    let resolver_bounds = peers.values().enumerate().map(|(index, module)| {
        let equality = (index != 0).then(|| quote!(, Signal = #signal));
        quote!(R: runtime::execution::deployment::RouteResolver<super::#module::Definition<L> #equality>,)
    });
    let bounds = quote!(#(#resolver_bounds)*);
    Ok((signal, bounds))
}
