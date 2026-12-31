//! Stable identity domains used before compiled-image densification.
//!
//! Source models, manifests, durable configuration, wire negotiation, and diagnostics use these
//! validated textual identities. They deliberately distinguish logical boundaries, end-to-end
//! flows, physical input/output endpoints, implementation capabilities, and each policy category
//! so values from unrelated domains cannot be exchanged accidentally. Backend projection assigns
//! deployment-local typed dense keys exactly once; numeric casts and stringify/reparse bridges are
//! not part of that conversion.

#![deny(unsafe_code, missing_docs, clippy::missing_docs_in_private_items)]

use std::{
    cmp::Ordering,
    fmt,
    hash::{Hash, Hasher},
    marker::PhantomData,
    ops::Deref,
    str::FromStr,
};

/// Reports text that is not a canonical stable identity.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("invalid stable identity '{value}': {reason}")]
pub struct InvalidStableId {
    /// Rejected identity text.
    value: Box<str>,
    /// Human-readable validation reason.
    reason: &'static str,
}

impl InvalidStableId {
    /// Keep the rejected identifier and its validation failure together.
    pub fn new(value: impl Into<Box<str>>, reason: &'static str) -> Self {
        Self {
            value: value.into(),
            reason,
        }
    }
}

/// One typed segment of a hierarchical stable identity.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum StablePathSegment {
    /// User-provided printable Unicode name.
    Name(/** Name text before canonical escaping. */ Box<str>),
    /// Durable reactor-bank index.
    BankIndex(/** Non-negative bank index. */ u32),
    /// Durable compiler-generated ordinal.
    GeneratedOrdinal(/** Non-negative generated ordinal. */ u32),
}

/// Canonical, segment-aware hierarchical stable identity.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct StablePath(
    /// Non-empty typed segments.
    Box<[StablePathSegment]>,
);

impl StablePath {
    /// Constructs a one-segment path from a user name.
    pub fn from_name(name: impl Into<Box<str>>) -> Result<Self, InvalidStableId> {
        Self::from_segments([StablePathSegment::Name(name.into())])
    }

    /// Constructs a non-empty path from typed segments.
    pub fn from_segments(
        segments: impl IntoIterator<Item = StablePathSegment>,
    ) -> Result<Self, InvalidStableId> {
        let segments = segments.into_iter().collect::<Vec<_>>();
        if segments.is_empty() {
            return Err(InvalidStableId::new("", "path is empty"));
        }
        for segment in &segments {
            if let StablePathSegment::Name(name) = segment {
                validate_name(name)?;
            }
        }
        Ok(Self(segments.into_boxed_slice()))
    }

    /// Appends a user-name segment.
    pub fn append_name(&self, name: impl Into<Box<str>>) -> Result<Self, InvalidStableId> {
        self.append(StablePathSegment::Name(name.into()))
    }

    /// Appends a typed bank-index segment.
    #[must_use]
    pub fn append_bank_index(&self, index: u32) -> Self {
        self.append(StablePathSegment::BankIndex(index))
            .expect("numeric segment is valid")
    }

    /// Appends a typed generated-ordinal segment.
    #[must_use]
    pub fn append_generated_ordinal(&self, ordinal: u32) -> Self {
        self.append(StablePathSegment::GeneratedOrdinal(ordinal))
            .expect("numeric segment is valid")
    }

    /// Returns the parent path, or `None` for a root segment.
    #[must_use]
    pub fn parent(&self) -> Option<Self> {
        (self.0.len() > 1).then(|| Self(self.0[..self.0.len() - 1].into()))
    }

    /// Returns the typed path segments.
    pub fn segments(&self) -> &[StablePathSegment] {
        &self.0
    }

    /// Extend a stable path by one typed segment.
    fn append(&self, segment: StablePathSegment) -> Result<Self, InvalidStableId> {
        let mut segments = self.0.to_vec();
        segments.push(segment);
        Self::from_segments(segments)
    }
}

/// Reject empty names and names with control characters.
fn validate_name(name: &str) -> Result<(), InvalidStableId> {
    if name.is_empty() {
        return Err(InvalidStableId::new(name, "name segment is empty"));
    }
    if name.chars().any(char::is_control) {
        return Err(InvalidStableId::new(name, "control character in name"));
    }
    Ok(())
}

/// Percent-encode reserved characters in a canonical path segment.
fn encode_name(name: &str, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
    for character in name.chars() {
        match character {
            '/' | '%' | '#' | '[' | ']' => {
                let mut bytes = [0; 4];
                for byte in character.encode_utf8(&mut bytes).bytes() {
                    write!(formatter, "%{byte:02X}")?;
                }
            }
            _ => formatter.write_str(character.encode_utf8(&mut [0; 4]))?,
        }
    }
    Ok(())
}

impl fmt::Display for StablePath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, segment) in self.0.iter().enumerate() {
            if index != 0 {
                formatter.write_str("/")?;
            }
            match segment {
                StablePathSegment::Name(name) => encode_name(name, formatter)?,
                StablePathSegment::BankIndex(value) => write!(formatter, "#b{value}")?,
                StablePathSegment::GeneratedOrdinal(value) => write!(formatter, "#g{value}")?,
            }
        }
        Ok(())
    }
}

/// Renders the canonical encoded text used to order compiled-image identities.
pub fn canonical_identity_text(identity: &impl fmt::Display) -> String {
    identity.to_string()
}

/// Parse a numeric segment without redundant leading zeros.
fn parse_number(value: &str, whole: &str) -> Result<u32, InvalidStableId> {
    if value.is_empty() || (value.len() > 1 && value.starts_with('0')) {
        return Err(InvalidStableId::new(whole, "noncanonical numeric segment"));
    }
    value
        .parse()
        .map_err(|_| InvalidStableId::new(whole, "numeric segment exceeds u32"))
}

/// Decode percent escapes and validate the resulting name.
fn decode_name(segment: &str, whole: &str) -> Result<Box<str>, InvalidStableId> {
    let bytes = segment.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len() {
                return Err(InvalidStableId::new(whole, "malformed percent escape"));
            }
            let hex = |byte| match byte {
                b'0'..=b'9' => Some(byte - b'0'),
                b'A'..=b'F' => Some(byte - b'A' + 10),
                _ => None,
            };
            let (Some(high), Some(low)) = (hex(bytes[index + 1]), hex(bytes[index + 2])) else {
                return Err(InvalidStableId::new(
                    whole,
                    "percent escape is not uppercase hex",
                ));
            };
            let byte = high << 4 | low;
            if !matches!(byte, b'/' | b'%' | b'#' | b'[' | b']') {
                return Err(InvalidStableId::new(whole, "unnecessary percent escape"));
            }
            decoded.push(byte);
            index += 3;
        } else {
            let tail = &segment[index..];
            let character = tail
                .chars()
                .next()
                .ok_or_else(|| InvalidStableId::new(whole, "invalid UTF-8"))?;
            if character.is_control() || matches!(character, '#' | '[' | ']') {
                return Err(InvalidStableId::new(
                    whole,
                    "unescaped reserved or control character",
                ));
            }
            let length = character.len_utf8();
            decoded.extend_from_slice(&bytes[index..index + length]);
            index += length;
        }
    }
    let decoded = String::from_utf8(decoded)
        .map_err(|_| InvalidStableId::new(whole, "invalid UTF-8"))?
        .into_boxed_str();
    validate_name(&decoded)?;
    Ok(decoded)
}

impl FromStr for StablePath {
    type Err = InvalidStableId;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value.is_empty() || value.starts_with('/') || value.ends_with('/') {
            return Err(InvalidStableId::new(
                value,
                "path is empty or has an empty segment",
            ));
        }
        let mut segments = Vec::new();
        for segment in value.split('/') {
            let parsed = if let Some(number) = segment.strip_prefix("#b") {
                StablePathSegment::BankIndex(parse_number(number, value)?)
            } else if let Some(number) = segment.strip_prefix("#g") {
                StablePathSegment::GeneratedOrdinal(parse_number(number, value)?)
            } else {
                StablePathSegment::Name(decode_name(segment, value)?)
            };
            segments.push(parsed);
        }
        Self::from_segments(segments)
    }
}

/// Validated stable non-hierarchical text.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct StableText(
    /// Validated non-hierarchical text.
    Box<str>,
);

impl StableText {
    /// Validates non-empty printable text without surrounding whitespace.
    pub fn new(value: impl Into<Box<str>>) -> Result<Self, InvalidStableId> {
        let value = value.into();
        if value.is_empty() || value.trim() != &*value || value.chars().any(char::is_control) {
            Err(InvalidStableId::new(
                value,
                "text is empty, contains controls, or has surrounding whitespace",
            ))
        } else {
            Ok(Self(value))
        }
    }

    /// Returns the validated text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for StableText {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Define a distinct identifier type backed by validated text.
macro_rules! text_id {
    ($(#[$attribute:meta])* $name:ident) => {
        $(#[$attribute])*
        #[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
        pub struct $name(
            /// Validated stable text.
            StableText,
        );

        impl $name {
            /// Validates and constructs this identity.
            pub fn new(value: impl Into<Box<str>>) -> Result<Self, InvalidStableId> {
                StableText::new(value).map(Self)
            }
            /// Returns the canonical identity text.
            pub fn as_str(&self) -> &str { self.0.as_str() }
        }
        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result { self.0.fmt(formatter) }
        }
        impl FromStr for $name {
            type Err = InvalidStableId;
            fn from_str(value: &str) -> Result<Self, Self::Err> { Self::new(value) }
        }

    };
}

/// Define a distinct identifier type backed by a stable path.
macro_rules! path_id {
    ($(#[$attribute:meta])* $name:ident) => {
        $(#[$attribute])*
        #[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
        pub struct $name(
            /// Validated typed stable path.
            StablePath,
        );

        impl $name {
            /// Parses and constructs this canonical hierarchical identity.
            pub fn new(value: impl AsRef<str>) -> Result<Self, InvalidStableId> {
                value.as_ref().parse().map(Self)
            }
            /// Constructs this identity from an already validated typed path.
            pub fn from_path(path: StablePath) -> Self { Self(path) }
            /// Returns the typed stable path.
            pub fn path(&self) -> &StablePath { &self.0 }
            /// Returns the canonical identity text.
            pub fn to_canonical_string(&self) -> String { self.0.to_string() }
            /// Returns the parent identity, if it has one.
            pub fn parent(&self) -> Option<Self> { self.0.parent().map(Self) }
            /// Appends a user-name segment while retaining this identity type.
            pub fn append_name(&self, name: impl Into<Box<str>>) -> Result<Self, InvalidStableId> {
                self.0.append_name(name).map(Self)
            }
            /// Appends a bank-index segment while retaining this identity type.
            pub fn append_bank_index(&self, index: u32) -> Self { Self(self.0.append_bank_index(index)) }
            /// Appends a generated-ordinal segment while retaining this identity type.
            pub fn append_generated_ordinal(&self, ordinal: u32) -> Self { Self(self.0.append_generated_ordinal(ordinal)) }
        }
        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result { self.0.fmt(formatter) }
        }
        impl FromStr for $name {
            type Err = InvalidStableId;
            fn from_str(value: &str) -> Result<Self, Self::Err> { Self::new(value) }
        }
        impl Deref for $name {
            type Target = StablePath;
            fn deref(&self) -> &Self::Target { &self.0 }
        }

    };
}

text_id!(
    /// Stable identity of an application topology.
    ApplicationId
);
text_id!(
    /// Stable identity of a component contract.
    ContractId
);
text_id!(
    /// Stable identity of a federated compilation member.
    FederateId
);
text_id!(
    /// Stable identity of a selected component implementation.
    ImplementationId
);
text_id!(
    /// Rust target triple selected for a deployment artifact.
    TargetTriple
);
text_id!(
    /// Stable identity of a runtime backend capability.
    RuntimeBackendId
);
text_id!(
    /// Stable identity of a payload codec capability.
    CodecCapabilityId
);
text_id!(
    /// Stable identity of a transport capability.
    TransportCapabilityId
);
text_id!(
    /// Stable identity grouping one or more concrete boundary routes into an end-to-end flow.
    FlowId
);
path_id!(
    /// Stable identity of a logical component instance.
    ComponentInstanceId
);
path_id!(
    /// Stable identity of a reactor instance.
    ReactorId
);
path_id!(
    /// Stable identity of an action.
    ActionId
);
path_id!(
    /// Stable identity of a port.
    PortId
);
path_id!(
    /// Stable identity of a reaction.
    ReactionId
);
path_id!(
    /// Stable identity of a mode.
    ModeId
);
path_id!(
    /// Stable identity of a source-declared placement group.
    PlacementGroupId
);
path_id!(
    /// Stable identity of a scheduler and logical-time domain.
    StableEnclaveId
);
path_id!(
    /// Stable identity of a logical recording or routing boundary.
    BoundaryId
);
path_id!(
    /// Stable identity of a physical input or output boundary.
    PhysicalBoundaryId
);

/// Stable identity of a generated implementation binding slot.
pub struct BindingSlotId<T> {
    /// Typed hierarchical stable path.
    path: StablePath,
    /// Compile-time binding category without runtime representation.
    marker: PhantomData<fn() -> T>,
}

impl<T> BindingSlotId<T> {
    /// Parses and constructs a canonical binding-slot identity.
    pub fn new(value: impl AsRef<str>) -> Result<Self, InvalidStableId> {
        Ok(Self {
            path: value.as_ref().parse()?,
            marker: PhantomData,
        })
    }

    /// Constructs a binding identity from a typed path.
    pub fn from_path(path: StablePath) -> Self {
        Self {
            path,
            marker: PhantomData,
        }
    }

    /// Returns the typed stable path.
    pub fn path(&self) -> &StablePath {
        &self.path
    }

    /// Returns the parent slot identity, if it has one.
    pub fn parent(&self) -> Option<Self> {
        self.path.parent().map(Self::from_path)
    }

    /// Appends a user-name segment while retaining the binding category.
    pub fn append_name(&self, name: impl Into<Box<str>>) -> Result<Self, InvalidStableId> {
        self.path.append_name(name).map(Self::from_path)
    }

    /// Appends a bank-index segment while retaining the binding category.
    pub fn append_bank_index(&self, index: u32) -> Self {
        Self::from_path(self.path.append_bank_index(index))
    }

    /// Appends a generated ordinal while retaining the binding category.
    pub fn append_generated_ordinal(&self, ordinal: u32) -> Self {
        Self::from_path(self.path.append_generated_ordinal(ordinal))
    }
}

impl<T> Clone for BindingSlotId<T> {
    fn clone(&self) -> Self {
        Self::from_path(self.path.clone())
    }
}
impl<T> fmt::Debug for BindingSlotId<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_tuple("BindingSlotId")
            .field(&self.path.to_string())
            .finish()
    }
}
impl<T> PartialEq for BindingSlotId<T> {
    fn eq(&self, other: &Self) -> bool {
        self.path == other.path
    }
}
impl<T> Eq for BindingSlotId<T> {}
impl<T> PartialOrd for BindingSlotId<T> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl<T> Ord for BindingSlotId<T> {
    fn cmp(&self, other: &Self) -> Ordering {
        self.path.cmp(&other.path)
    }
}
impl<T> Hash for BindingSlotId<T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.path.hash(state);
    }
}
impl<T> fmt::Display for BindingSlotId<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.path.fmt(formatter)
    }
}
impl<T> FromStr for BindingSlotId<T> {
    type Err = InvalidStableId;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::new(value)
    }
}

/// A logical occurrence at a port, independent of its execution-image storage.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum ObservationPoint {
    /// The producer publishes a value before connection delays apply.
    Publication(PortId),
    /// The destination receives a value after its connection delay.
    Delivery(PortId),
}

impl ObservationPoint {
    /// Return the stable port identity for compiler binding.
    pub fn port(&self) -> &PortId {
        match self {
            Self::Publication(port) | Self::Delivery(port) => port,
        }
    }
}

impl fmt::Display for ObservationPoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Publication(port) => write!(f, "{port} publication"),
            Self::Delivery(port) => write!(f, "{port} delivery"),
        }
    }
}

#[cfg(test)]
mod tests;
