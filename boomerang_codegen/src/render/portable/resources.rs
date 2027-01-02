//! Fixed integer target measurements. Policy and report types stay in host tooling.
use crate::{PayloadExports, PortableOptions};
use boomerang_builder::compiler::{local::OwnedLocalSchedule, ImplementationId, OwnedEnclaveImage};
use proc_macro2::TokenStream;
use quote::quote;
use std::collections::BTreeMap;

// The resource record is consumed by cargo-boomerang. Generated fixture tests check both sides.
/// Marker that identifies the resource record for cargo-boomerang.
const MAGIC: u64 = 0x424f4f4d52455331;
/// Layout revision of the target resource record.
const VERSION: u64 = 0;
/// Number of 64-bit words in the resource record.
const WORDS: usize = 43;

/// Emit target measurements and compiled capacities for host inspection.
pub(super) fn render(
    image: &OwnedEnclaveImage,
    exports: &BTreeMap<ImplementationId, PayloadExports>,
    options: &PortableOptions,
    local: &OwnedLocalSchedule,
    application: &syn::Path,
) -> TokenStream {
    let bounds = image.storage_bounds();
    let (state, payload, scratch) = (
        bounds.state_bytes(),
        bounds.payload_bytes(),
        bounds.scratch_bytes(),
    );
    let abi = boomerang_runtime_types::binding::PORTABLE_CALLBACK_ABI;
    let counts = [
        image.reactors().len(),
        image.actions().len(),
        image.ports().len(),
        image.modes().len(),
        image.scopes().len(),
        image.reactions().len(),
    ];
    let (events, slots, commands, admissions) = (
        local.capacities.events,
        options.payload_slots,
        local.capacities.commands_per_invocation,
        options.admissions,
    );
    let active = local.capacities.active_invocations;
    let commands_usize = commands as usize;
    let (output_sizes, output_aligns) = output_layouts(image, exports);
    let layouts = resource_layouts(commands_usize);
    quote! {
        impl<C: runtime::execution::timing::Clock, F: runtime::execution::failure::FailureSignal> GeneratedApplication<C, F> {
            const __BOOMERANG_RESOURCE_LAYOUT: [u64; #WORDS] = {
                let sizes = [0usize, #(#output_sizes),*];
                let aligns = [1usize, #(#output_aligns),*];
                let mut output_bytes = 0usize;
                let mut output_align = 1usize;
                let mut index = 0;
                while index < sizes.len() {
                    if sizes[index] > output_bytes { output_bytes = sizes[index]; }
                    index += 1;
                }
                index = 0;
                while index < aligns.len() {
                    if aligns[index] > output_align { output_align = aligns[index]; }
                    index += 1;
                }
                [#MAGIC, #VERSION, #WORDS as u64, #state, #payload, #scratch,
                 #abi as u64, #(#counts as u64,)* #events as u64, #slots as u64,
                 #commands as u64, #commands as u64, #admissions as u64, #active as u64, #layouts]
            };
        }
        #[used]
        #[cfg_attr(target_vendor = "apple", unsafe(link_section = "__DATA,__bg_resources"))]
        #[cfg_attr(not(target_vendor = "apple"), unsafe(link_section = ".boomerang.resources"))]
        static BOOMERANG_RESOURCE_LAYOUT: [u64; #WORDS] = <#application>::__BOOMERANG_RESOURCE_LAYOUT;
    }
}

/// Report one total output size per callback and the alignment of every output.
fn output_layouts(
    image: &OwnedEnclaveImage,
    exports: &BTreeMap<ImplementationId, PayloadExports>,
) -> (Vec<TokenStream>, Vec<TokenStream>) {
    let mut output_sizes = Vec::new();
    let mut output_aligns = Vec::new();
    for arguments in image.callback_arguments() {
        let mut sizes = Vec::new();
        for argument in arguments {
            let boomerang_builder::compiler::CallbackArgument::Output(key) = argument else {
                continue;
            };
            let ty = super::deployment::port_type(image, *key, exports);
            sizes
                .push(quote!(core::mem::size_of::<runtime::execution::context::OutputSlot<#ty>>()));
            output_aligns.push(
                quote!(core::mem::align_of::<runtime::execution::context::OutputSlot<#ty>>()),
            );
        }
        if !sizes.is_empty() {
            output_sizes.push(quote!(#(#sizes)+*));
        }
    }
    (output_sizes, output_aligns)
}

/// Emit size and alignment pairs in resource record order.
fn resource_layouts(commands: usize) -> TokenStream {
    let layout = |ty: TokenStream| quote!(core::mem::size_of::<#ty>() as u64, core::mem::align_of::<#ty>() as u64,);
    let backing = [
        quote!(States),
        quote!(MeasuredPayloadStorage),
        quote!(Storage),
        quote!(<Definition as runtime::execution::application::ApplicationDefinition>::Gate),
        quote!(runtime::execution::invocation::InvocationBuffer<#commands>),
        quote!(runtime::execution::context::Staging<Payload, #commands>),
        quote!(InvocationFrame<'static>),
    ]
    .map(layout);
    let owner = [
        quote!(C),
        quote!(F),
        quote!(Self),
        quote!(ApplicationBindings),
    ]
    .map(layout);
    quote!(#(#backing)* output_bytes as u64, output_align as u64, #(#owner)*)
}
