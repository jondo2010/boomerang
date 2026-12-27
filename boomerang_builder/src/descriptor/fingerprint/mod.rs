//! Optional host-only canonical preimage encoding and BLAKE3 hashing.
//!
//! Encoding v1 tags top-level descriptor sections. Fields in nested fixed-schema records are
//! positional in declaration order.

use super::*;
use boomerang_runtime_types::binding::DescriptorFingerprint;

/// Version of the canonical byte layout.
const ENCODING_VERSION: u32 = 1;
/// Section tag for the component contract identifier.
const CONTRACT_ID: u8 = 0x01;
/// Section tag for the contract revision.
const CONTRACT_VERSION: u8 = 0x02;
/// Section tag for macro ABI compatibility.
const MACRO_ABI: u8 = 0x03;
/// Section tag for reactor instances.
const REACTOR_SLOTS: u8 = 0x10;
/// Section tag for port declarations.
const PORT_SLOTS: u8 = 0x11;
/// Section tag for action declarations.
const ACTION_SLOTS: u8 = 0x12;
/// Section tag for callback slots.
const REACTION_SLOTS: u8 = 0x13;
/// Section tag for modal declarations.
const MODE_SLOTS: u8 = 0x14;
/// Section tag for state storage.
const STATE_SLOTS: u8 = 0x15;
/// Section tag for payload codecs.
const CODEC_SLOTS: u8 = 0x16;
/// Section tag for links between reactions and resources.
const RELATIONSHIPS: u8 = 0x17;
/// Section tag for placement constraints.
const PLACEMENT_GROUPS: u8 = 0x18;
/// Section tag for enclave declarations.
const ENCLAVES: u8 = 0x19;
/// Section tag for resource limits.
const BOUNDS: u8 = 0x1a;
/// Section tag for reactor metadata.
const REACTOR_DECLARATION: u8 = 0x1c;

/// Private incremental encoder for the descriptor fingerprint byte stream.
struct CanonicalWriter(
    /// BLAKE3 state receiving the canonical bytes.
    blake3::Hasher,
);

impl CanonicalWriter {
    /// Initialize BLAKE3 with the component descriptor context.
    fn new() -> Self {
        Self(blake3::Hasher::new_derive_key(
            "boomerang.component-descriptor",
        ))
    }

    /// Finalize the canonical stream as a descriptor fingerprint.
    fn finish(self) -> DescriptorFingerprint {
        DescriptorFingerprint::new(*self.0.finalize().as_bytes())
    }

    /// Feed bytes to the hash without a length prefix.
    fn bytes(&mut self, value: &[u8]) {
        self.0.update(value);
    }

    /// Encode a single byte without padding.
    fn u8(&mut self, value: u8) {
        self.bytes(&[value]);
    }

    /// Encode four bytes in little-endian order.
    fn u32(&mut self, value: u32) {
        self.bytes(&value.to_le_bytes());
    }

    /// Encode eight bytes in little-endian order.
    fn u64(&mut self, value: u64) {
        self.bytes(&value.to_le_bytes());
    }

    /// Prefix the UTF-8 bytes with their 64-bit length.
    fn string(&mut self, value: &str) {
        self.u64(u64::try_from(value.len()).expect("string length exceeds u64"));
        self.bytes(value.as_bytes());
    }

    /// Encode the slot path as a length-prefixed string.
    fn slot_id<T>(&mut self, value: &BindingSlotId<T>) {
        self.string(&value.path().to_string());
    }

    /// Write a presence byte before any slot identifier.
    fn option_slot_id<T>(&mut self, value: &Option<BindingSlotId<T>>) {
        match value {
            None => self.u8(0),
            Some(value) => {
                self.u8(1);
                self.slot_id(value);
            }
        }
    }

    /// Distinguish an unknown bound from a known value of zero.
    fn descriptor_bound(&mut self, value: DescriptorBound) {
        match value {
            DescriptorBound::Unknown => self.u8(0),
            DescriptorBound::Known(value) => {
                self.u8(1);
                self.u64(value);
            }
        }
    }
}

impl ComponentDescriptor {
    /// Computes the versioned canonical fingerprint of this descriptor.
    ///
    /// Include the macro ABI and all descriptor fields. Preserve relationship positions,
    /// initializer capabilities, lifecycle triggers, mode scopes, and transition semantics.
    /// This fingerprint is the metadata-to-payload compatibility check for generated bindings.
    pub fn fingerprint(&self) -> DescriptorFingerprint {
        self.encode_fingerprint(true)
    }

    /// Return the implementation identity shared by instances with distinct timer offsets.
    /// Use the full fingerprint for target validation.
    pub fn implementation_fingerprint(&self) -> DescriptorFingerprint {
        self.encode_fingerprint(false)
    }

    /// Preserve existing supervised codes. Zero denotes an ordinary callback.
    fn effect_code(contract: boomerang_runtime_types::image::EffectContract) -> u8 {
        use boomerang_runtime_types::image::EffectContract;
        match contract {
            EffectContract::Unsupervised => 0xff,
            EffectContract::Supervised(point) => point as u8,
        }
    }

    /// Keep the configured encoding unchanged and omit only instance timer offsets for catalog matching.
    fn encode_fingerprint(&self, configured: bool) -> DescriptorFingerprint {
        let mut writer = CanonicalWriter::new();
        writer.u32(ENCODING_VERSION);

        writer.u8(CONTRACT_ID);
        writer.string(&self.contract_id.to_string());
        writer.u8(CONTRACT_VERSION);
        writer.u64(self.contract_version);
        writer.u8(MACRO_ABI);
        writer.u32(self.macro_abi);

        writer.u8(REACTOR_SLOTS);
        writer.u64(u64::try_from(self.reactor_slots.len()).expect("slot count exceeds u64"));
        for slot in &self.reactor_slots {
            writer.slot_id(&slot.id);
            writer.option_slot_id(&slot.parent);
            if let Some(capabilities) = &slot.capabilities {
                writer.u8(1);
                match &capabilities.source {
                    Some(source) => {
                        writer.u8(1);
                        writer.string(source);
                    }
                    None => writer.u8(0),
                }
                writer.u8(u8::from(capabilities.clock_control));
                writer.u8(u8::from(capabilities.output_observer));
                writer.u64(capabilities.actions.len() as u64);
                for action in &capabilities.actions {
                    writer.slot_id(action);
                }
            } else {
                writer.u8(0);
            }
        }
        writer.u8(PORT_SLOTS);
        writer.u64(u64::try_from(self.port_slots.len()).expect("slot count exceeds u64"));
        for slot in &self.port_slots {
            writer.slot_id(&slot.id);
            writer.slot_id(&slot.reactor);
            writer.u8(match slot.direction {
                PortDirection::Input => 0,
                PortDirection::Output => 1,
            });
        }
        writer.u8(ACTION_SLOTS);
        writer.u64(u64::try_from(self.action_slots.len()).expect("slot count exceeds u64"));
        for slot in &self.action_slots {
            writer.slot_id(&slot.id);
            writer.slot_id(&slot.reactor);
        }
        writer.u8(REACTION_SLOTS);
        writer.u64(u64::try_from(self.reaction_slots.len()).expect("slot count exceeds u64"));
        for slot in &self.reaction_slots {
            writer.u32(slot.declaration_position);
            writer.u8(slot.external_effect.map_or(0, Self::effect_code));
            writer.slot_id(&slot.id);
            writer.slot_id(&slot.reactor);
        }
        writer.u8(MODE_SLOTS);
        writer.u64(u64::try_from(self.mode_slots.len()).expect("slot count exceeds u64"));
        for slot in &self.mode_slots {
            writer.slot_id(&slot.id);
            writer.slot_id(&slot.reactor);
            writer.option_slot_id(&slot.parent);
            writer.u8(u8::from(slot.initial));
        }
        writer.u8(STATE_SLOTS);
        writer.u64(u64::try_from(self.state_slots.len()).expect("slot count exceeds u64"));
        for slot in &self.state_slots {
            writer.slot_id(&slot.id);
            writer.slot_id(&slot.reactor);
        }
        writer.u8(CODEC_SLOTS);
        writer.u64(u64::try_from(self.codec_slots.len()).expect("slot count exceeds u64"));
        for slot in &self.codec_slots {
            writer.slot_id(&slot.id);
        }
        writer.u8(RELATIONSHIPS);
        writer
            .u64(u64::try_from(self.relationships.len()).expect("relationship count exceeds u64"));
        for relationship in &self.relationships {
            writer.slot_id(&relationship.reaction);
            writer.u8(match relationship.kind {
                DescriptorRelationshipKind::Trigger => 0,
                DescriptorRelationshipKind::Use => 1,
                DescriptorRelationshipKind::Effect => 2,
                DescriptorRelationshipKind::Mode => 3,
                DescriptorRelationshipKind::Scope => 4,
            });
            match &relationship.target {
                DescriptorRelationshipTarget::Port(value) => {
                    writer.u8(0);
                    writer.slot_id(value);
                }
                DescriptorRelationshipTarget::Action(value) => {
                    writer.u8(1);
                    writer.slot_id(value);
                }
                DescriptorRelationshipTarget::Mode(value) => {
                    writer.u8(2);
                    writer.slot_id(value);
                }
                DescriptorRelationshipTarget::Lifecycle(value) => {
                    writer.u8(3);
                    writer.u8(match value {
                        DescriptorLifecycle::Startup => 0,
                        DescriptorLifecycle::Shutdown => 1,
                        DescriptorLifecycle::Reset => 2,
                    });
                }
                DescriptorRelationshipTarget::Lexical(value) => {
                    writer.u8(4);
                    writer.string(&value.to_string());
                }
            }
            match relationship.mode_transition {
                None => writer.u8(0),
                Some(ModeTransitionKind::Reset) => {
                    writer.u8(1);
                    writer.u8(0);
                }
                Some(ModeTransitionKind::History) => {
                    writer.u8(1);
                    writer.u8(1);
                }
            }
            writer.u32(relationship.declaration_position);
        }
        writer.u8(PLACEMENT_GROUPS);
        writer.u64(u64::try_from(self.placement_groups.len()).expect("group count exceeds u64"));
        for group in &self.placement_groups {
            writer.slot_id(&group.id);
            writer.option_slot_id(&group.parent);
        }
        writer.u8(ENCLAVES);
        writer.u64(u64::try_from(self.enclaves.len()).expect("enclave count exceeds u64"));
        for enclave in &self.enclaves {
            writer.slot_id(&enclave.id);
            writer.slot_id(&enclave.root);
        }
        writer.u8(BOUNDS);
        writer.descriptor_bound(self.bounds.queue_capacity);
        writer.descriptor_bound(self.bounds.payload_bytes);
        writer.descriptor_bound(self.bounds.state_bytes);
        writer.descriptor_bound(self.bounds.scratch_bytes);

        // Extend the encoding only for reactor declarations. Existing descriptors
        // retain their published fingerprints.
        if let Some(declaration) = &self.declaration {
            use crate::compiler::{ReactionArgument, ReactorField};
            writer.u8(REACTOR_DECLARATION);
            writer.u64(declaration.fields.len() as u64);
            for field in &declaration.fields {
                match field {
                    ReactorField::Modes(name, initial) => {
                        writer.u8(8);
                        writer.string(name);
                        writer.string(initial);
                    }
                    ReactorField::ScopedChild(name, mode) => {
                        writer.u8(10);
                        writer.string(name);
                        writer.string(mode);
                    }
                    ReactorField::Child(name) => {
                        writer.u8(5);
                        writer.string(name);
                    }
                    ReactorField::ChildInput(name, schema) => {
                        writer.u8(6);
                        writer.string(name);
                        writer.string(schema.key);
                    }
                    ReactorField::ChildOutput(name, schema) => {
                        writer.u8(7);
                        writer.string(name);
                        writer.string(schema.key);
                    }
                    ReactorField::Input(name, schema) => {
                        writer.u8(0);
                        writer.string(name);
                        writer.string(schema.key);
                    }
                    ReactorField::Output(name, schema) => {
                        writer.u8(1);
                        writer.string(name);
                        writer.string(schema.key);
                    }
                    ReactorField::ScopedTimer(name, offset, period, mode) => {
                        writer.u8(11);
                        writer.string(name);
                        writer.string(mode);
                        if configured {
                            writer.u64(*offset);
                        }
                        writer.u64(period.unwrap_or(0));
                    }
                    ReactorField::Periodic(name, offset, period) => {
                        writer.u8(3);
                        writer.string(name);
                        if configured {
                            writer.u64(*offset);
                        }
                        writer.u64(*period);
                    }
                    ReactorField::Physical(name, nanos, mode, schema) => {
                        writer.string(schema.key);
                        if let Some(scope) = mode {
                            writer.u8(13);
                            writer.string(scope);
                        } else {
                            writer.u8(12);
                        }
                        writer.string(name);
                        writer.u64(*nanos);
                    }
                    ReactorField::Logical(name, nanos, mode, schema) => {
                        writer.string(schema.key);
                        if let Some(scope) = mode {
                            writer.u8(9);
                            writer.string(scope);
                        } else {
                            writer.u8(4);
                        }
                        writer.string(name);
                        writer.u64(*nanos);
                    }
                    ReactorField::Deadline(name, nanos) => {
                        writer.u8(14);
                        writer.string(name);
                        writer.u64(*nanos);
                    }
                    ReactorField::Timer(name, nanos) => {
                        writer.u8(2);
                        writer.string(name);
                        if configured {
                            writer.u64(*nanos);
                        }
                    }
                }
            }
            writer.u64(declaration.reactions.len() as u64);
            for method in &declaration.reactions {
                writer.u32(method.priority);
                writer.u8(method.external_effect.map_or(0, Self::effect_code));
                // Preserve the original absent (0) and handler (1) encodings.
                use boomerang_runtime_types::image::DeadlineMiss;
                match &method.deadline {
                    None => writer.u8(0),
                    Some((ns, response)) => {
                        writer.u8(match response {
                            DeadlineMiss::Handler(_) => 1,
                            DeadlineMiss::Skip => 2,
                            DeadlineMiss::ExecuteLate => 3,
                            DeadlineMiss::Fault => 4,
                        });
                        writer.u64(*ns);
                        if let DeadlineMiss::Handler(handler) = response {
                            writer.string(handler);
                        }
                    }
                }
                writer.u8(u8::from(method.mutable));
                writer.u64(method.arguments.len() as u64);
                for argument in &method.arguments {
                    writer.u8(match argument {
                        ReactionArgument::Aggregate(..) => 9,
                        ReactionArgument::Read(_) => 0,
                        ReactionArgument::Write(_) => 1,
                        ReactionArgument::OptionalRead(_) => 2,
                        ReactionArgument::Tag => 3,
                        ReactionArgument::Stop => 4,
                        ReactionArgument::Presence(_) => 5,
                        ReactionArgument::Schedule(_) => 6,
                        ReactionArgument::Transition(_, ModeTransitionKind::Reset) => 7,
                        ReactionArgument::Transition(_, ModeTransitionKind::History) => 8,
                    });
                    if let ReactionArgument::Aggregate(name, width) = argument {
                        writer.string(name);
                        writer.u32(*width);
                    } else if let ReactionArgument::Transition(name, _) = argument {
                        writer.string(name);
                    } else if let Some(name) = argument.name() {
                        writer.string(name);
                    }
                }
            }
        }
        writer.finish()
    }
}

#[cfg(test)]
mod tests;
