//! Explicit Node callbacks for the generated application.
#![allow(non_snake_case, non_camel_case_types)]
use boomerang_runtime::execution::{context::*, invocation::CallbackOutcome};
use boomerang_runtime_types::binding::{DescriptorFingerprint, PORTABLE_CALLBACK_ABI};

/// Pin the target contract independently of the host registration.
pub struct Payload;
impl ComponentPayload for Payload {
    const DESCRIPTOR_FINGERPRINT: DescriptorFingerprint = DescriptorFingerprint::new([
        245, 212, 58, 247, 46, 133, 171, 154, 73, 177, 176, 57, 119, 144, 173, 46, 164, 44, 178,
        146, 50, 250, 93, 114, 245, 104, 138, 180, 122, 112, 182, 97,
    ]);
    const CALLBACK_ABI: u32 = PORTABLE_CALLBACK_ABI;
}
pub struct NodeState {
    pub own: crate::OwnedState,
}
pub type type_state_Node = NodeState;
pub fn state_Node() -> NodeState {
    NodeState {
        own: crate::initialize(),
    }
}
pub type port_Node_2finput = crate::PortValue;
pub type port_Node_2foutput = crate::PortValue;
pub type action_Node_2flater = crate::ActionValue;
pub type action_Node_2fcount = u64;

pub fn reaction_Node_2fstart<V, const N: usize>(
    ctx: &mut Context<'_, V, N>,
    state: &mut NodeState,
    _: LifecycleRef,
    mut later: ActionRef<'_, action_Node_2flater, impl Fn(action_Node_2flater) -> V>,
    mut count: ActionRef<'_, action_Node_2fcount, impl Fn(action_Node_2fcount) -> V>,
    mut output: OutputRef<'_, port_Node_2foutput>,
) -> CallbackOutcome {
    crate::record(state.own.0, ctx.get_tag(), 0);
    if state.own.0 == 1 {
        ctx.schedule_action(&mut count, 11, Some(core::time::Duration::from_nanos(1)))
            .unwrap();
        ctx.set_output(&mut output, crate::Token(6));
        ctx.set_output(&mut output, crate::Token(7));
        ctx.schedule_action(
            &mut later,
            crate::Token(9),
            Some(core::time::Duration::from_nanos(5)),
        )
        .unwrap();
        if crate::exhaust() {
            for _ in 0..20 {
                ctx.schedule_action(&mut later, crate::Token(10), None).ok();
            }
        }
    }
    CallbackOutcome {
        failed: ctx.failed(),
        ..CallbackOutcome::unit()
    }
}

pub fn reaction_Node_2freceive<V, const N: usize>(
    ctx: &mut Context<'_, V, N>,
    state: &mut NodeState,
    input: Option<&port_Node_2finput>,
) -> CallbackOutcome {
    crate::record(state.own.0, ctx.get_tag(), input.unwrap().0);
    CallbackOutcome {
        failed: ctx.failed(),
        ..CallbackOutcome::unit()
    }
}

pub fn reaction_Node_2fdelayed<V, const N: usize>(
    ctx: &mut Context<'_, V, N>,
    state: &mut NodeState,
    later: ActionRef<'_, action_Node_2flater, impl Fn(action_Node_2flater) -> V>,
) -> CallbackOutcome {
    crate::record(
        state.own.0,
        ctx.get_tag(),
        ctx.get_action_value(&later).unwrap().0,
    );
    CallbackOutcome {
        failed: ctx.failed(),
        ..CallbackOutcome::unit()
    }
}

pub fn reaction_Node_2fnumber<V, const N: usize>(
    ctx: &mut Context<'_, V, N>,
    state: &mut NodeState,
    count: ActionRef<'_, action_Node_2fcount, impl Fn(action_Node_2fcount) -> V>,
) -> CallbackOutcome {
    crate::record(
        state.own.0,
        ctx.get_tag(),
        *ctx.get_action_value(&count).unwrap() as u32,
    );
    CallbackOutcome {
        failed: ctx.failed(),
        ..CallbackOutcome::unit()
    }
}

pub fn reaction_Node_2fentered<V, const N: usize>(
    ctx: &mut Context<'_, V, N>,
    _: &mut NodeState,
    _: LifecycleRef,
) -> CallbackOutcome {
    crate::mode_entered();
    CallbackOutcome {
        failed: ctx.failed(),
        ..CallbackOutcome::unit()
    }
}

pub fn reaction_Node_2ffinish<V, const N: usize>(
    ctx: &mut Context<'_, V, N>,
    state: &mut NodeState,
    _: LifecycleRef,
    mut later: ActionRef<'_, action_Node_2flater, impl Fn(action_Node_2flater) -> V>,
) -> CallbackOutcome {
    crate::record(state.own.0, ctx.get_tag(), 99);
    if crate::reject_shutdown() {
        ctx.schedule_action(&mut later, crate::Token(42), None).ok();
    }
    CallbackOutcome {
        failed: ctx.failed(),
        ..CallbackOutcome::unit()
    }
}
