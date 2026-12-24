//! Project the compiler's independent domain sizes and immutable rank tables into Rust.
use boomerang_builder::compiler::{local::OwnedLocalSchedule, OwnedEnclaveImage};
use proc_macro2::TokenStream;
use quote::quote;

/// Select the runtime backing and initialize it with this Enclave's declarations.
pub(super) fn render(image: &OwnedEnclaveImage, local: &OwnedLocalSchedule) -> TokenStream {
    let reactors = image.reactors().len();
    let actions = image.actions().len();
    let ports = image.ports().len();
    let modes = image.modes().len();
    let scopes = image.scopes().len();
    let reactions = image.reactions().len();
    let events = local.capacities.events as usize;
    let commands = local.capacities.commands_per_invocation as usize;
    let admissions = local.capacities.admissions as usize;
    let lanes = local.capacities.active_invocations as usize;
    let (ready_type, ready) = if lanes == 1 && image.routes().is_empty() && modes == 0 {
        let (ranks, order) = local.reaction_ranks(image);
        let indices = order.iter().copied().map(super::indices::reaction);
        (
            quote!(runtime::storage::scheduler::RankedReady<#reactions, { #reactions.div_ceil(usize::BITS as usize) }>),
            quote!({
                static RANKS: [u32; #reactions] = [#(#ranks),*];
                static ORDER: [ReactionIndex; #reactions] = [#(#indices),*];
                runtime::storage::scheduler::RankedReady::new(&RANKS, &ORDER)
            }),
        )
    } else {
        (quote!(()), quote!(()))
    };

    quote! {
        /// Canonical storage with the domain lengths and capacities of this Enclave.
        pub type Storage = runtime::storage::scheduler::ExactSchedulerStorage<
            #ready_type, #reactors, #actions, #ports, #modes, #scopes, #reactions,
            #events, #commands, #admissions, #lanes, { #ports.div_ceil(usize::BITS as usize) },
        >;

        fn new_storage() -> Result<Storage, runtime::error::ExecutionError> {
            Storage::new(E0_IMAGE.reactors.as_slice(), #ready)
        }
    }
}
