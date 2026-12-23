//! Deliberately invalid exports retain every unrelated generated binding.
#[cfg(not(any(feature = "missing-export", feature = "wrong-type")))]
pub use crate::node::reaction_Node_2fstart;
#[cfg(not(any(feature = "fingerprint-mismatch", feature = "abi-mismatch")))]
pub use crate::node::Payload;
pub use crate::node::{
    action_Node_2fcount, action_Node_2flater, port_Node_2finput, port_Node_2foutput,
    reaction_Node_2fdelayed, reaction_Node_2fentered, reaction_Node_2ffinish,
    reaction_Node_2fnumber, reaction_Node_2freceive, state_Node, type_state_Node,
};

/// The wrong target callback type must fail at the generated call site.
#[cfg(feature = "wrong-type")]
#[allow(non_snake_case)]
pub fn reaction_Node_2fstart(_: u32) {}

/// An invalid identity must reject the generated artifact before initialization.
#[cfg(any(feature = "fingerprint-mismatch", feature = "abi-mismatch"))]
pub struct Payload;
#[cfg(any(feature = "fingerprint-mismatch", feature = "abi-mismatch"))]
impl boomerang_runtime::execution::context::ComponentPayload for Payload {
    const DESCRIPTOR_FINGERPRINT: boomerang_runtime_types::binding::DescriptorFingerprint = if cfg!(
        feature = "fingerprint-mismatch"
    ) {
        boomerang_runtime_types::binding::DescriptorFingerprint::new([0; 32])
    } else {
        <crate::node::Payload as boomerang_runtime::execution::context::ComponentPayload>::DESCRIPTOR_FINGERPRINT
    };
    const CALLBACK_ABI: u32 = if cfg!(feature = "abi-mismatch") {
        2
    } else {
        boomerang_runtime_types::binding::PORTABLE_CALLBACK_ABI
    };
}
