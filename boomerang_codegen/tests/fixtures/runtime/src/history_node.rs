//! Explicit HistoryNode callbacks for the generated application.
#![allow(non_snake_case, non_camel_case_types)]
use boomerang_runtime::execution::{context::*, invocation::CallbackOutcome};
use boomerang_runtime_types::binding::{DescriptorFingerprint, PORTABLE_CALLBACK_ABI};

/// Pin the target contract independently of the host registration.
pub struct Payload;
impl ComponentPayload for Payload {
    const DESCRIPTOR_FINGERPRINT: DescriptorFingerprint = DescriptorFingerprint::new([
        52, 210, 144, 21, 230, 133, 226, 44, 10, 188, 243, 45, 6, 1, 68, 194, 13, 171, 181, 82,
        133, 53, 78, 217, 220, 59, 215, 216, 112, 173, 176, 201,
    ]);
    const CALLBACK_ABI: u32 = PORTABLE_CALLBACK_ABI;
}
pub use crate::{initialize as state_HistoryNode, OwnedState as type_state_HistoryNode};
pub type action_HistoryNode_2flater = crate::Token;

pub fn reaction_HistoryNode_2fexit<V, const N: usize>(
    ctx: &mut Context<'_, V, N>,
    _: &mut crate::OwnedState,
    _: LifecycleRef,
    idle: ModeRef,
) -> CallbackOutcome {
    crate::record(1, ctx.get_tag(), 1);
    idle.set(ctx);
    CallbackOutcome {
        failed: ctx.failed(),
        ..CallbackOutcome::unit()
    }
}

pub fn reaction_HistoryNode_2fenter<V, const N: usize>(
    ctx: &mut Context<'_, V, N>,
    _: &mut crate::OwnedState,
    _: LifecycleRef,
    active: ModeRef,
) -> CallbackOutcome {
    crate::record(1, ctx.get_tag(), 2);
    active.set(ctx);
    CallbackOutcome {
        failed: ctx.failed(),
        ..CallbackOutcome::unit()
    }
}

pub fn reaction_HistoryNode_2fstart<V, const N: usize>(
    ctx: &mut Context<'_, V, N>,
    _: &mut crate::OwnedState,
    _: LifecycleRef,
    mut later: ActionRef<'_, action_HistoryNode_2flater, impl Fn(action_HistoryNode_2flater) -> V>,
) -> CallbackOutcome {
    crate::record(1, ctx.get_tag(), 0);
    ctx.schedule_action(
        &mut later,
        crate::Token(17),
        Some(core::time::Duration::from_nanos(10)),
    )
    .unwrap();
    CallbackOutcome {
        failed: ctx.failed(),
        ..CallbackOutcome::unit()
    }
}

pub fn reaction_HistoryNode_2freceive<V, const N: usize>(
    ctx: &mut Context<'_, V, N>,
    _: &mut crate::OwnedState,
    later: ActionRef<'_, action_HistoryNode_2flater, impl Fn(action_HistoryNode_2flater) -> V>,
) -> CallbackOutcome {
    crate::record(1, ctx.get_tag(), ctx.get_action_value(&later).unwrap().0);
    CallbackOutcome {
        failed: ctx.failed(),
        ..CallbackOutcome::unit()
    }
}
