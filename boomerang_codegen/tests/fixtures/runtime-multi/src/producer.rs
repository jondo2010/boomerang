//! Explicit Source callbacks for the generated application.
#![allow(non_snake_case, non_camel_case_types)]
use boomerang_runtime::execution::{context::*, invocation::CallbackOutcome};
use boomerang_runtime_types::binding::{DescriptorFingerprint, PORTABLE_CALLBACK_ABI};

/// Pin the target contract independently of the host registration.
pub struct Payload;
impl ComponentPayload for Payload {
    const DESCRIPTOR_FINGERPRINT: DescriptorFingerprint = DescriptorFingerprint::new([
        206, 197, 239, 224, 40, 193, 90, 224, 211, 122, 234, 185, 69, 220, 222, 68, 244, 227, 185,
        160, 100, 102, 221, 55, 60, 84, 73, 117, 45, 110, 220, 176,
    ]);
    const CALLBACK_ABI: u32 = PORTABLE_CALLBACK_ABI;
}
pub struct SourceState {
    pub state: crate::SourceState,
}
pub type type_state_Source = SourceState;
pub fn state_Source() -> SourceState {
    SourceState {
        state: crate::source_state(),
    }
}
pub type port_Source_2foutput = crate::Token;
pub type action_Source_2fnative = u32;
pub type action_Source_2fagain = u32;

pub fn reaction_Source_2fstart<V, const N: usize>(
    ctx: &mut Context<'_, V, N>,
    state: &mut SourceState,
    _: LifecycleRef,
    mut output: OutputRef<'_, port_Source_2foutput>,
    mut again: ActionRef<'_, action_Source_2fagain, impl Fn(action_Source_2fagain) -> V>,
) -> CallbackOutcome {
    crate::source_entered(&mut state.state);
    ctx.set_output(&mut output, crate::Token(7));
    if !cfg!(feature = "delayed") && !cfg!(feature = "physical-route") {
        ctx.schedule_action(&mut again, 8, None).unwrap();
    }
    CallbackOutcome {
        failed: ctx.failed(),
        ..CallbackOutcome::unit()
    }
}

pub fn reaction_Source_2fnext<V, const N: usize>(
    ctx: &mut Context<'_, V, N>,
    _: &mut SourceState,
    again: ActionRef<'_, action_Source_2fagain, impl Fn(action_Source_2fagain) -> V>,
    mut output: OutputRef<'_, port_Source_2foutput>,
) -> CallbackOutcome {
    ctx.set_output(
        &mut output,
        crate::Token(*ctx.get_action_value(&again).unwrap()),
    );
    CallbackOutcome {
        failed: ctx.failed(),
        ..CallbackOutcome::unit()
    }
}

pub fn reaction_Source_2finput<V, const N: usize>(
    ctx: &mut Context<'_, V, N>,
    _: &mut SourceState,
    native: ActionRef<'_, action_Source_2fnative, impl Fn(action_Source_2fnative) -> V>,
    mut output: OutputRef<'_, port_Source_2foutput>,
) -> CallbackOutcome {
    ctx.set_output(
        &mut output,
        crate::Token(*ctx.get_action_value(&native).unwrap()),
    );
    CallbackOutcome {
        failed: ctx.failed(),
        ..CallbackOutcome::unit()
    }
}
