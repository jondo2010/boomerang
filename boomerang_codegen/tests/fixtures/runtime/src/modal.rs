//! Explicit Modal callbacks for the generated application.
#![allow(non_snake_case, non_camel_case_types)]
use boomerang_runtime::execution::{context::*, invocation::CallbackOutcome};
use boomerang_runtime_types::binding::{DescriptorFingerprint, PORTABLE_CALLBACK_ABI};

/// Pin the target contract independently of the host registration.
pub struct Payload;
impl ComponentPayload for Payload {
    const DESCRIPTOR_FINGERPRINT: DescriptorFingerprint = DescriptorFingerprint::new([
        200, 190, 144, 71, 230, 53, 31, 177, 126, 74, 77, 80, 181, 41, 206, 93, 200, 202, 210, 237,
        22, 77, 3, 168, 33, 177, 20, 238, 82, 241, 85, 61,
    ]);
    const CALLBACK_ABI: u32 = PORTABLE_CALLBACK_ABI;
}
pub use crate::{initialize as state_Modal, OwnedState as type_state_Modal};

pub fn reaction_Modal_2ftimer<V, const N: usize>(
    ctx: &mut Context<'_, V, N>,
    _: &mut crate::OwnedState,
    _: LifecycleRef,
    active: ModeRef,
) -> CallbackOutcome {
    crate::record(1, ctx.get_tag(), 5);
    if ctx.get_tag().offset() == core::time::Duration::from_nanos(5) {
        active.set(ctx);
    }
    CallbackOutcome {
        failed: ctx.failed(),
        ..CallbackOutcome::unit()
    }
}
