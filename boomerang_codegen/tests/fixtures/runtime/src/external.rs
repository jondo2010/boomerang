//! Explicit External callbacks for the generated application.
#![allow(non_snake_case, non_camel_case_types)]
use boomerang_runtime::execution::{context::*, invocation::CallbackOutcome};
use boomerang_runtime_types::binding::{DescriptorFingerprint, PORTABLE_CALLBACK_ABI};

/// Pin the target contract independently of the host registration.
pub struct Payload;
impl ComponentPayload for Payload {
    const DESCRIPTOR_FINGERPRINT: DescriptorFingerprint = DescriptorFingerprint::new([
        137, 91, 21, 185, 43, 135, 112, 181, 192, 95, 200, 56, 182, 255, 18, 25, 157, 108, 41, 182,
        202, 225, 65, 234, 133, 54, 243, 154, 75, 5, 49, 9,
    ]);
    const CALLBACK_ABI: u32 = PORTABLE_CALLBACK_ABI;
}
pub use crate::{initialize as state_External, OwnedState as type_state_External};
pub type action_External_2fnative = crate::Token;

pub fn reaction_External_2fstart<V, const N: usize>(
    ctx: &mut Context<'_, V, N>,
    _: &mut crate::OwnedState,
    _: LifecycleRef,
) -> CallbackOutcome {
    CallbackOutcome {
        failed: ctx.failed(),
        ..CallbackOutcome::unit()
    }
}

pub fn reaction_External_2fdevice<V, const N: usize>(
    ctx: &mut Context<'_, V, N>,
    _: &mut crate::OwnedState,
    _: LifecycleRef,
) -> CallbackOutcome {
    let effect = crate::physical_effect(ctx.get_tag());
    CallbackOutcome {
        effect: effect.into(),
        failed: ctx.failed(),
    }
}

pub fn reaction_External_2finput<V, const N: usize>(
    ctx: &mut Context<'_, V, N>,
    _: &mut crate::OwnedState,
    mut native: ActionRef<'_, action_External_2fnative, impl Fn(action_External_2fnative) -> V>,
) -> CallbackOutcome {
    crate::native_received(ctx.get_action_value(&native).unwrap().0);
    if crate::fail_input() {
        ctx.schedule_action(
            &mut native,
            crate::Token(255),
            Some(core::time::Duration::MAX),
        )
        .ok();
    }
    CallbackOutcome {
        failed: ctx.failed(),
        ..CallbackOutcome::unit()
    }
}

pub fn reaction_External_2ffinish<V, const N: usize>(
    ctx: &mut Context<'_, V, N>,
    _: &mut crate::OwnedState,
    _: LifecycleRef,
) -> CallbackOutcome {
    CallbackOutcome {
        failed: ctx.failed(),
        ..CallbackOutcome::unit()
    }
}
