//! Explicit Periodic callbacks for the generated application.
#![allow(non_snake_case, non_camel_case_types)]
use boomerang_runtime::execution::{context::*, invocation::CallbackOutcome};
use boomerang_runtime_types::binding::{DescriptorFingerprint, PORTABLE_CALLBACK_ABI};

/// Pin the target contract independently of the host registration.
pub struct Payload;
impl ComponentPayload for Payload {
    const DESCRIPTOR_FINGERPRINT: DescriptorFingerprint = DescriptorFingerprint::new([
        125, 202, 93, 129, 181, 109, 123, 132, 248, 209, 71, 88, 146, 247, 1, 91, 56, 33, 99, 98,
        198, 20, 59, 214, 164, 216, 244, 62, 249, 140, 58, 205,
    ]);
    const CALLBACK_ABI: u32 = PORTABLE_CALLBACK_ABI;
}
pub use crate::{initialize as state_Periodic, OwnedState as type_state_Periodic};
pub type action_Periodic_2flater = crate::Token;

pub fn reaction_Periodic_2fstart<V, const N: usize>(
    ctx: &mut Context<'_, V, N>,
    _: &mut crate::OwnedState,
    _: LifecycleRef,
    mut later: ActionRef<'_, action_Periodic_2flater, impl Fn(action_Periodic_2flater) -> V>,
) -> CallbackOutcome {
    crate::record(1, ctx.get_tag(), 0);
    ctx.schedule_action(&mut later, crate::Token(9), None)
        .unwrap();
    CallbackOutcome {
        failed: ctx.failed(),
        ..CallbackOutcome::unit()
    }
}

pub fn reaction_Periodic_2fmicrostep<V, const N: usize>(
    ctx: &mut Context<'_, V, N>,
    _: &mut crate::OwnedState,
    later: ActionRef<'_, action_Periodic_2flater, impl Fn(action_Periodic_2flater) -> V>,
) -> CallbackOutcome {
    crate::record(1, ctx.get_tag(), ctx.get_action_value(&later).unwrap().0);
    CallbackOutcome {
        failed: ctx.failed(),
        ..CallbackOutcome::unit()
    }
}

pub fn reaction_Periodic_2ftimer<V, const N: usize>(
    ctx: &mut Context<'_, V, N>,
    _: &mut crate::OwnedState,
    _: LifecycleRef,
) -> CallbackOutcome {
    crate::record(1, ctx.get_tag(), 5);
    CallbackOutcome {
        failed: ctx.failed(),
        ..CallbackOutcome::unit()
    }
}

pub fn reaction_Periodic_2ffinish<V, const N: usize>(
    ctx: &mut Context<'_, V, N>,
    _: &mut crate::OwnedState,
    _: LifecycleRef,
) -> CallbackOutcome {
    crate::record(1, ctx.get_tag(), 99);
    CallbackOutcome {
        failed: ctx.failed(),
        ..CallbackOutcome::unit()
    }
}
