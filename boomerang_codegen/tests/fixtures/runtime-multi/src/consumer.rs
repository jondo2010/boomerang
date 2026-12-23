//! Explicit Sink callbacks for the generated application.
#![allow(non_snake_case, non_camel_case_types)]
use boomerang_runtime::execution::{context::*, invocation::CallbackOutcome};
use boomerang_runtime_types::binding::{DescriptorFingerprint, PORTABLE_CALLBACK_ABI};

/// Pin the target contract independently of the host registration.
pub struct Payload;
impl ComponentPayload for Payload {
    const DESCRIPTOR_FINGERPRINT: DescriptorFingerprint = DescriptorFingerprint::new([
        221, 5, 135, 61, 144, 67, 97, 57, 204, 205, 143, 208, 107, 123, 44, 186, 81, 74, 55, 69,
        167, 111, 86, 4, 202, 160, 229, 241, 63, 199, 153, 26,
    ]);
    const CALLBACK_ABI: u32 = PORTABLE_CALLBACK_ABI;
}
pub struct SinkState {
    pub state: crate::SinkState,
}
pub type type_state_Sink = SinkState;
pub fn state_Sink() -> SinkState {
    SinkState {
        state: crate::sink_state(),
    }
}
pub type port_Sink_2finput = crate::Token;

pub fn reaction_Sink_2freceive<V, const N: usize>(
    ctx: &mut Context<'_, V, N>,
    state: &mut SinkState,
    input: Option<&port_Sink_2finput>,
) -> CallbackOutcome {
    crate::received(&mut state.state, ctx.get_tag(), input.unwrap());
    CallbackOutcome {
        failed: ctx.failed(),
        ..CallbackOutcome::unit()
    }
}
