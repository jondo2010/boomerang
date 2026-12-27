//! Explicit DeadlineNode callbacks for the generated application.
#![allow(non_snake_case, non_camel_case_types)]
use boomerang_runtime::execution::{context::*, invocation::CallbackOutcome};
use boomerang_runtime_types::binding::{DescriptorFingerprint, PORTABLE_CALLBACK_ABI};

/// Pin the target contract independently of the host registration.
pub struct Payload;
impl ComponentPayload for Payload {
    const DESCRIPTOR_FINGERPRINT: DescriptorFingerprint = DescriptorFingerprint::new([
        45, 83, 152, 225, 246, 83, 166, 79, 215, 169, 22, 246, 252, 139, 176, 2, 225, 96, 245, 150,
        106, 255, 156, 177, 9, 135, 133, 78, 210, 253, 118, 19,
    ]);
    const CALLBACK_ABI: u32 = PORTABLE_CALLBACK_ABI;
}
pub use crate::{initialize as state_DeadlineNode, OwnedState as type_state_DeadlineNode};

pub fn reaction_DeadlineNode_2fbody<V, const N: usize>(
    ctx: &mut Context<'_, V, N>,
    _: &mut crate::OwnedState,
    _: LifecycleRef,
) -> CallbackOutcome {
    let effect = {
        crate::record(1, ctx.get_tag(), 77);
        boomerang_runtime::sched::effects::DirectOutcome::Committed
    };
    CallbackOutcome {
        effect: effect.into(),
        failed: ctx.failed(),
    }
}

pub fn reaction_DeadlineNode_2fhandler<V, const N: usize>(
    ctx: &mut Context<'_, V, N>,
    _: &mut crate::OwnedState,
) -> CallbackOutcome {
    let effect = {
        crate::record(1, ctx.get_tag(), 88);
        boomerang_runtime::sched::effects::DirectOutcome::Committed
    };
    CallbackOutcome {
        effect: effect.into(),
        failed: ctx.failed(),
    }
}
