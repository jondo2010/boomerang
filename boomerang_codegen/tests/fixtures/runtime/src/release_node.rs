//! Explicit ReleaseNode callbacks for the generated application.
#![allow(non_snake_case, non_camel_case_types)]
use boomerang_runtime::execution::{context::*, invocation::CallbackOutcome};
use boomerang_runtime_types::binding::{DescriptorFingerprint, PORTABLE_CALLBACK_ABI};

/// Pin the target contract independently of the host registration.
pub struct Payload;
impl ComponentPayload for Payload {
    const DESCRIPTOR_FINGERPRINT: DescriptorFingerprint = DescriptorFingerprint::new([
        86, 20, 231, 60, 46, 254, 106, 25, 67, 75, 117, 189, 225, 64, 109, 13, 114, 59, 244, 55,
        20, 88, 117, 245, 143, 77, 122, 101, 64, 160, 12, 221,
    ]);
    const CALLBACK_ABI: u32 = PORTABLE_CALLBACK_ABI;
}
pub struct ReleaseNodeState {
    pub own: crate::OwnedState,
}
pub type type_state_ReleaseNode = ReleaseNodeState;
pub fn state_ReleaseNode() -> ReleaseNodeState {
    ReleaseNodeState {
        own: crate::initialize(),
    }
}
pub type port_ReleaseNode_2foutput = crate::Token;
pub type action_ReleaseNode_2flater = u64;

pub fn reaction_ReleaseNode_2fstart<V, const N: usize>(
    ctx: &mut Context<'_, V, N>,
    state: &mut ReleaseNodeState,
    _: LifecycleRef,
    mut output: OutputRef<'_, port_ReleaseNode_2foutput>,
    mut later: ActionRef<'_, action_ReleaseNode_2flater, impl Fn(action_ReleaseNode_2flater) -> V>,
) -> CallbackOutcome {
    assert!(
        output.is_none(),
        "the new machine starts with an empty port"
    );
    ctx.set_output(&mut output, crate::Token(state.own.0));
    ctx.schedule_action(&mut later, 1, Some(core::time::Duration::from_nanos(1)))
        .unwrap();
    CallbackOutcome {
        failed: ctx.failed(),
        ..CallbackOutcome::unit()
    }
}

pub fn reaction_ReleaseNode_2fnext<V, const N: usize>(
    ctx: &mut Context<'_, V, N>,
    _: &mut ReleaseNodeState,
    _: ActionRef<'_, action_ReleaseNode_2flater, impl Fn(action_ReleaseNode_2flater) -> V>,
) -> CallbackOutcome {
    crate::delivered();
    CallbackOutcome {
        failed: ctx.failed(),
        ..CallbackOutcome::unit()
    }
}
