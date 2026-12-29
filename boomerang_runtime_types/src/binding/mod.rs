//! Descriptor identity shared by compiler and target payloads.
//! Hashing stays in host tooling. Const comparisons require no allocator.

tinymap::key_type!(
    /// Position in one implementation's signature list before deadline handlers are grouped.
    pub MethodIndex
);

/// Macro ABI for the component descriptor and its payload.
pub const COMPONENT_DESCRIPTOR_MACRO_ABI: u32 = 0;

/// Fingerprint of one canonical component implementation descriptor.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[repr(transparent)]
pub struct DescriptorFingerprint([u8; 32]);

impl DescriptorFingerprint {
    /// Constructs a fingerprint from its complete byte representation.
    pub const fn new(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// Returns the complete byte representation.
    pub const fn to_bytes(self) -> [u8; 32] {
        self.0
    }

    /// Compares two fingerprints during const evaluation.
    pub const fn matches(self, other: Self) -> bool {
        let mut index = 0;
        while index < self.0.len() {
            if self.0[index] != other.0[index] {
                return false;
            }
            index += 1;
        }
        true
    }
}

/// Const-asserts that an application's expected fingerprint matches its component payload.
///
/// Incompatible declarations fail during constant evaluation.
/// ```compile_fail
/// use boomerang_runtime_types::binding::{assert_descriptor_fingerprint, DescriptorFingerprint};
/// const _: () = assert_descriptor_fingerprint(
///     DescriptorFingerprint::new([0; 32]), DescriptorFingerprint::new([1; 32]));
/// ```
pub const fn assert_descriptor_fingerprint(
    expected: DescriptorFingerprint,
    actual: DescriptorFingerprint,
) {
    assert!(expected.matches(actual), "descriptor fingerprint mismatch");
}

/// Callback ABI of replacement payload exports.
pub const PORTABLE_CALLBACK_ABI: u32 = 0;
