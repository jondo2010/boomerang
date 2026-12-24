//! Explicit ResetNode callbacks for the generated application.
#![allow(non_snake_case, non_camel_case_types)]
use boomerang_runtime::execution::{context::*, invocation::CallbackOutcome};
use boomerang_runtime_types::binding::{DescriptorFingerprint, PORTABLE_CALLBACK_ABI};

/// Pin the target contract independently of the host registration.
pub struct Payload;
impl ComponentPayload for Payload {
    const DESCRIPTOR_FINGERPRINT: DescriptorFingerprint = DescriptorFingerprint::new([
        95, 1, 236, 123, 23, 162, 230, 130, 39, 22, 40, 68, 23, 89, 138, 101, 210, 18, 61, 17, 53,
        243, 212, 15, 75, 146, 78, 116, 15, 33, 54, 138,
    ]);
    const CALLBACK_ABI: u32 = PORTABLE_CALLBACK_ABI;
}
pub use crate::{initialize as state_ResetNode, OwnedState as type_state_ResetNode};
pub type action_ResetNode_2flater = crate::Token;

pub fn reaction_ResetNode_2fstart<V, const N: usize>(
    ctx: &mut Context<'_, V, N>,
    _: &mut crate::OwnedState,
    _: LifecycleRef,
    mut later: ActionRef<'_, action_ResetNode_2flater, impl Fn(action_ResetNode_2flater) -> V>,
) -> CallbackOutcome {
    ctx.schedule_action(
        &mut later,
        crate::Token(10),
        Some(core::time::Duration::from_nanos(10)),
    )
    .ok();
    CallbackOutcome {
        failed: ctx.failed(),
        ..CallbackOutcome::unit()
    }
}

pub fn reaction_ResetNode_2frestart<V, const N: usize>(
    ctx: &mut Context<'_, V, N>,
    _: &mut crate::OwnedState,
    _: LifecycleRef,
    active: ModeRef,
) -> CallbackOutcome {
    active.set(ctx);
    CallbackOutcome {
        failed: ctx.failed(),
        ..CallbackOutcome::unit()
    }
}

pub fn reaction_ResetNode_2fdelivered<V, const N: usize>(
    ctx: &mut Context<'_, V, N>,
    _: &mut crate::OwnedState,
    _: ActionRef<'_, action_ResetNode_2flater, impl Fn(action_ResetNode_2flater) -> V>,
) -> CallbackOutcome {
    crate::delivered();
    CallbackOutcome {
        failed: ctx.failed(),
        ..CallbackOutcome::unit()
    }
}

pub fn reaction_ResetNode_2freentered<V, const N: usize>(
    ctx: &mut Context<'_, V, N>,
    _: &mut crate::OwnedState,
) -> CallbackOutcome {
    crate::mode_entered();
    CallbackOutcome {
        failed: ctx.failed(),
        ..CallbackOutcome::unit()
    }
}
