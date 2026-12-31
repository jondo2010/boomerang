//! Portable payload identities. Composite keys depend only on their elements
//! and dimensions. They never contain Rust type names or process-local IDs.
//!
//! Give each payload contract a unique versioned key.
//! Use the same key on the build host and the target. Change it when the payload contract becomes incompatible.

use super::*;

/// A versioned payload contract. Give application types a stable, unique key.
#[diagnostic::on_unimplemented(
    message = "this port payload needs a stable schema",
    note = "implement boomerang::PortPayload for this type"
)]
pub trait PortPayload: 'static {
    /// Stable key shared by declarations and targets that exchange this payload type.
    const KEY: SchemaKey;
    /// Bind a canonical codec only for opt-in payloads.
    #[cfg(feature = "persistence")]
    fn persistence() -> Option<PayloadCodec> {
        None
    }
}

/// Fixed storage for a compile-time schema key. No target allocation.
#[derive(Clone, Copy)]
pub struct SchemaKey {
    /// UTF-8 key bytes followed by unused capacity.
    bytes: [u8; 256],
    /// Number of bytes in the valid UTF-8 prefix.
    len: usize,
}

impl SchemaKey {
    /// Starting buffer for compile-time key construction.
    const EMPTY: Self = Self {
        bytes: [0; 256],
        len: 0,
    };
    /// Construct a schema key from its versioned name.
    ///
    /// # Panics
    ///
    /// Panics if the name is empty or exceeds 256 UTF-8 bytes.
    pub const fn new(name: &str) -> Self {
        assert!(!name.is_empty(), "empty payload key");
        Self::EMPTY.append(name)
    }
    /// Use the Cargo package as the namespace when a build script and target share a module.
    #[doc(hidden)]
    pub const fn derived(package: &str, path: &str) -> Self {
        // The crate identifier differs between build.rs and each target in this package.
        let mut offset = 0;
        while offset < path.len() && path.as_bytes()[offset] != b':' {
            offset += 1;
        }
        Self::new(package).append(path.split_at(offset).1)
    }

    /// Appends UTF-8 text after a capacity check.
    const fn append(mut self, text: &str) -> Self {
        let bytes = text.as_bytes();
        assert!(
            self.len + bytes.len() <= self.bytes.len(),
            "payload key exceeds 256 bytes"
        );
        let mut i = 0;
        while i < bytes.len() {
            self.bytes[self.len] = bytes[i];
            self.len += 1;
            i += 1;
        }
        self
    }
    /// Appends a decimal number in most significant digit order.
    const fn number(self, n: usize) -> Self {
        let mut result = if n < 10 { self } else { self.number(n / 10) };
        assert!(
            result.len < result.bytes.len(),
            "payload key exceeds 256 bytes"
        );
        result.bytes[result.len] = b'0' + (n % 10) as u8;
        result.len += 1;
        result
    }
    /// Prefixes a nested key with its byte length to preserve boundaries.
    const fn element(self, other: &Self) -> Self {
        self.number(other.len).append(":").append(other.as_str())
    }
    /// Borrow the complete key as UTF-8 text without the unused buffer space.
    pub const fn as_str(&self) -> &str {
        let (bytes, _) = self.bytes.split_at(self.len);
        match core::str::from_utf8(bytes) {
            Ok(key) => key,
            Err(_) => panic!("invalid payload key"),
        }
    }
}

/// Assigns stable versioned keys to built-in payloads.
macro_rules! primitive {
    ($($ty:ty => $key:literal),*) => {$(
        impl PortPayload for $ty {const KEY:SchemaKey=SchemaKey::new(concat!("boomerang/",$key,"/v1"));}
    )*}
}
impl PortPayload for u32 {
    const KEY: SchemaKey = SchemaKey::new("boomerang/u32/v1");
    #[cfg(feature = "persistence")]
    fn persistence() -> Option<PayloadCodec> {
        Some(PayloadCodec::of::<Self>())
    }
}
primitive!(
    u8=>"u8",u16=>"u16",u64=>"u64",u128=>"u128",
    i8=>"i8",i16=>"i16",i32=>"i32",i64=>"i64",i128=>"i128",
    bool=>"bool",f32=>"f32",f64=>"f64",char=>"char",()=>"unit"
);
impl<T: PortPayload, const N: usize> PortPayload for [T; N] {
    const KEY: SchemaKey = SchemaKey::new("boomerang/array/v1/")
        .number(N)
        .append("/")
        .element(&T::KEY);
}
impl<T: PortPayload> PortPayload for Option<T> {
    const KEY: SchemaKey = SchemaKey::new("boomerang/option/v1/").element(&T::KEY);
}
/// Derives tuple keys from the ordered keys of their elements.
macro_rules! tuples {
    ($t:ident $(,$tail:ident)*)=>{
        impl<$t:PortPayload,$($tail:PortPayload),*> PortPayload for ($t,$($tail,)*) {
            const KEY:SchemaKey=SchemaKey::new("boomerang/tuple/v1/").element(&$t::KEY)$(.element(&$tail::KEY))*;
        }
        tuples!($($tail),*);
    };
    ()=>{};
}
tuples!(A, B, C, D, E, F, G, H, I, J, K, L);

/// Returns the portable key when the local type matches.
pub(crate) fn key<T: PortPayload>(id: TypeId) -> Option<&'static str> {
    if id == TypeId::of::<T>() {
        Some(const { T::KEY.as_str() })
    } else {
        None
    }
}
