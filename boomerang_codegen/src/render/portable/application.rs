//! Checked portable application ownership.
//!
//! Each generated `Definition` selects concrete scheduler storage, admission backing, callback bindings, and identity checks.
//! Deployment definitions also provide route type evidence for startup validation.
//! A standalone route-less definition retains its existing `GeneratedApplication` wrapper and constructors.
//! Deployment composition exposes prepared resources for the application crate to move into its platform adapter.
use crate::{PayloadExports, PortableOptions};
use boomerang_builder::compiler::{ImplementationId, OwnedEnclaveImage};
use boomerang_runtime_types::binding::DescriptorFingerprint;
use proc_macro2::TokenStream;
use quote::quote;
use std::collections::BTreeMap;

/// Render setup checks before state initialization and nonblocking production-driver access.
pub(super) fn render(
    image: &OwnedEnclaveImage,
    exports: &BTreeMap<ImplementationId, PayloadExports>,
    fingerprints: &BTreeMap<ImplementationId, DescriptorFingerprint>,
    options: &PortableOptions,
    route_registry: TokenStream,
    composition: bool,
) -> TokenStream {
    let checks = identity_checks(image, exports, fingerprints);
    let definition = application_definition(image, options, route_registry, composition);
    let standalone = (!composition).then(|| {
        let deployment = deployment_definition(image, options);
        let application = standalone_application(image, exports);
        quote!(#deployment #application)
    });
    quote!(#checks #definition #standalone)
}

/// Emit compile-time fingerprint and callback ABI checks for selected payload exports.
fn identity_checks(
    image: &OwnedEnclaveImage,
    exports: &BTreeMap<ImplementationId, PayloadExports>,
    fingerprints: &BTreeMap<ImplementationId, DescriptorFingerprint>,
) -> TokenStream {
    let selected = image
        .required_bindings()
        .iter()
        .map(|binding| binding.implementation())
        .collect::<std::collections::BTreeSet<_>>();
    let identities = exports.iter().filter(|(implementation, export)| export.authored.is_none() && selected.contains(implementation)).map(|(implementation, namespace)| {
        let path = &namespace.path;
        let fingerprint = fingerprints[implementation].to_bytes();
        quote! {
            const _: () = ::boomerang_runtime_types::binding::assert_descriptor_fingerprint(
                ::boomerang_runtime_types::binding::DescriptorFingerprint::new([#(#fingerprint),*]),
                <#path::Payload as runtime::execution::context::ComponentPayload>::DESCRIPTOR_FINGERPRINT);
            const _: () = assert!(<#path::Payload as runtime::execution::context::ComponentPayload>::CALLBACK_ABI == ::boomerang_runtime_types::binding::PORTABLE_CALLBACK_ABI, "portable callback ABI mismatch");
        }
    });
    quote!(#(#identities)*)
}

/// Generate binding kind lookup and route registration for the application definition.
fn binding_registry(
    image: &OwnedEnclaveImage,
    route_registry: TokenStream,
    parameters: Option<&TokenStream>,
    arguments: Option<&TokenStream>,
) -> TokenStream {
    let kinds = image.required_bindings().iter().map(|binding| {
        let kind = proc_macro2::Ident::new(
            &format!("{:?}", binding.kind()),
            proc_macro2::Span::call_site(),
        );
        quote!(BindingKind::#kind)
    });
    quote! {
        impl #parameters runtime::execution::setup::BindingRegistry for Definition #arguments {
            #route_registry
            fn kind(&self, slot: BindingSlotIndex) -> Option<BindingKind> {
                const KINDS: TinyMapRef<'static, BindingSlotIndex, BindingKind> = TinyMapRef::from_slice(&[#(#kinds),*]);
                KINDS.get(slot).copied()
            }
        }
    }
}

/// Emit the enclave definition with its schedule, storage and admission policy.
fn application_definition(
    image: &OwnedEnclaveImage,
    options: &PortableOptions,
    route_registry: TokenStream,
    composition: bool,
) -> TokenStream {
    let routed = !image.routes().is_empty();
    let parameters = routed.then(|| quote!(<L: runtime::storage::LeaseStorage>));
    let arguments = routed.then(|| quote!(<L>));
    let marker = routed.then(|| quote!({ marker: core::marker::PhantomData<fn() -> L> }));
    let definition = if routed {
        quote!(Definition #parameters #marker)
    } else {
        quote!(Definition;)
    };
    let registry = if routed {
        quote!(&Self {
            marker: core::marker::PhantomData
        })
    } else {
        quote!(&Self)
    };
    let routes = image.routes().len();
    let reactor_count = image.reactors().len();
    let admissions = options.admissions as usize;
    let allow_late = options.allow_execute_late;
    let gate = if composition {
        quote!(runtime::execution::ingress::IngressBacking<'static, IngressValue #arguments, #admissions, #reactor_count, #routes>)
    } else {
        quote!(runtime::sched::admission::DeterministicGate<'static, #admissions, #reactor_count>)
    };
    let schedule = if routed {
        quote!(E0_SCHEDULE
            .shared()
            .with_routes(E0_LOCAL_ROUTES)
            .expect("invalid generated route schedule"))
    } else {
        quote!(E0_SCHEDULE.shared())
    };
    let bindings = binding_registry(
        image,
        route_registry,
        parameters.as_ref(),
        arguments.as_ref(),
    );
    quote! {
        /// Shared checked descriptor and policies for this application definition.
        pub(super) static E0_SCHEDULE: LocalScheduleView<'static> = match EnclaveImageView::new(E0_IMAGE) {
            Ok(image) => match LocalScheduleView::new(image, E0_LOCAL) {
                Ok(local) => local,
                Err(_) => panic!("invalid generated local schedule"),
            },
            Err(_) => panic!("invalid generated Enclave image"),
        };
        /// Concrete storage and callback types selected by this compilation.
        pub struct #definition
        #bindings
        impl #parameters runtime::execution::application::ApplicationDefinition for Definition #arguments {
            const REGISTRY: &'static Self = #registry;
            type Storage = Storage;
            type Gate = #gate;
            type Bindings = ApplicationBindings #arguments;
            const ALLOW_EXECUTE_LATE: bool = #allow_late;
            fn schedule() -> LocalScheduleView<'static> { #schedule }
            fn storage() -> Result<Storage, runtime::error::ExecutionError> { new_storage() }
            fn admission(local: LocalScheduleView<'static>, epoch: runtime::time::ExecutionEpoch) -> Result<Self::Gate, runtime::error::ExecutionError> {
                Self::Gate::new(local, epoch)
            }
        }
    }
}

/// Adapt the standalone schedule to bounded deployment ingress.
fn deployment_definition(image: &OwnedEnclaveImage, options: &PortableOptions) -> TokenStream {
    let reactor_count = image.reactors().len();
    let admissions = options.admissions as usize;
    let allow_late = options.allow_execute_late;
    quote! {
        /// Deployment registration over the same checked standalone schedule and callback storage.
        /// Its bounded ingress backing supports platform producers while standalone `Definition` retains its original admission storage.
        pub struct DeploymentDefinition;
        impl runtime::execution::setup::BindingRegistry for DeploymentDefinition {
            fn kind(&self, slot: BindingSlotIndex) -> Option<BindingKind> {
                runtime::execution::setup::BindingRegistry::kind(<Definition as runtime::execution::application::ApplicationDefinition>::REGISTRY, slot)
            }
        }
        impl runtime::execution::application::ApplicationDefinition for DeploymentDefinition {
            const REGISTRY: &'static Self = &Self;
            type Storage = Storage;
            type Gate = runtime::execution::ingress::IngressBacking<'static, IngressValue, #admissions, #reactor_count, 0>;
            type Bindings = ApplicationBindings;
            const ALLOW_EXECUTE_LATE: bool = #allow_late;
            fn schedule() -> LocalScheduleView<'static> { <Definition as runtime::execution::application::ApplicationDefinition>::schedule() }
            fn storage() -> Result<Storage, runtime::error::ExecutionError> { new_storage() }
            fn admission(local: LocalScheduleView<'static>, epoch: runtime::time::ExecutionEpoch) -> Result<Self::Gate, runtime::error::ExecutionError> {
                Self::Gate::new(local, epoch)
            }
        }
    }
}

/// Generate the standalone application wrapper and its typed input methods.
fn standalone_application(
    image: &OwnedEnclaveImage,
    exports: &BTreeMap<ImplementationId, PayloadExports>,
) -> TokenStream {
    let factories = super::bindings::factory_types(image, exports);
    let factory_generics = &factories.factory_generics;
    let factory_bounds = &factories.factory_bounds;
    let (input_bindings, input_methods) = super::input::render(image, exports);
    let reactor_count = image.reactors().len();
    let summaries = image.reactors().iter().map(|(key, row)| {
        let binding = image
            .required_bindings()
            .get(row.state_binding())
            .expect("checked state binding");
        let label = format!("{}/{}", binding.component(), binding.symbol());
        let index = super::indices::reactor(key);
        quote!((#label, self.inner.direct_effects(#index)?))
    });
    quote! {
        #input_bindings
        /// Named application interface over the shared runtime owner.
        #[repr(transparent)]
        pub struct GeneratedApplication<C, F = runtime::execution::failure::DeterministicSignal> {
            inner: runtime::execution::application::DefinedInstance<Definition, C, F>,
        }
        impl<C: runtime::execution::timing::Clock> GeneratedApplication<C> {
            /// Construct application state after runtime profile validation.
            pub fn new(profile: runtime::execution::setup::ExecutionProfile, clock: C) -> Result<Self, runtime::error::SetupError<'static>> {
                Self::with_platform(profile, clock, Default::default(), StateFactories::default())
            }
        }
        impl<C: runtime::execution::timing::Clock, F: runtime::execution::failure::FailureSignal> GeneratedApplication<C, F> {
            /// Construct validated runtime ownership with named state factories.
            pub fn with_platform<#(#factory_generics),*>(profile: runtime::execution::setup::ExecutionProfile, clock: C, signal: F, factories: StateFactories<#(#factory_generics),*>) -> Result<Self, runtime::error::SetupError<'static>>
            where #(#factory_bounds),* {
                Self::with_platform_and_diagnostics(profile,clock,signal,factories,Default::default())
            }
            /// Select the platform sink before schedule validation and factory initialization.
            pub fn with_platform_and_diagnostics<#(#factory_generics),*>(profile: runtime::execution::setup::ExecutionProfile, clock: C, signal: F, factories: StateFactories<#(#factory_generics),*>,diagnostics:runtime::diagnostics::Diagnostics) -> Result<Self, runtime::error::SetupError<'static>>
            where #(#factory_bounds),* {
                runtime::execution::application::instantiate_with_diagnostics::<Definition, _, _>(
                    profile, clock, signal, diagnostics,
                    move |initialization| ApplicationBindings::new(initialization, factories),
                ).map(|inner| Self { inner })
            }
            #input_methods
            /// Associate direct-effect evidence with stable authored reactor identities.
            pub fn direct_effects(&self) -> Result<[(&'static str, runtime::sched::effects::EffectSummary); #reactor_count], runtime::error::ExecutionError> { Ok([#(#summaries),*]) }
            #[allow(dead_code)]
            fn states(&self) -> &States { &self.inner.bindings().states }
            /// Return the number of reported callback invocations.
            pub fn executed_invocations(&self) -> u64 { self.inner.executed_invocations() }
            /// Borrow the caller's clock for deterministic advancement between turns.
            pub fn clock_mut(&mut self) -> &mut C { self.inner.clock_mut() }
        }
        impl<C: runtime::execution::timing::Clock, F: runtime::execution::failure::FailureSignal> runtime::execution::application::Steppable for GeneratedApplication<C, F> {
            type Clock = C;
            type Signal = F;
            fn diagnostic_scope(&self)->runtime::diagnostics::Scope<'_>{self.inner.platform_scope()}
            fn step(&mut self) -> Result<runtime::execution::driver::DriverStep, runtime::error::ExecutionError> { self.inner.step() }
            fn stop(&mut self, request: runtime::sched::lifecycle::StopRequest) -> Result<(), runtime::error::ExecutionError> { self.inner.stop(request) }
            fn clock(&self) -> &Self::Clock { self.inner.clock() }
            fn signal(&self) -> &Self::Signal { self.inner.signal() }
        }
    }
}
