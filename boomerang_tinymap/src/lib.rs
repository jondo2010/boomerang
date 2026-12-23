#![no_std]
#![doc=include_str!( "../README.md")]
//! ## Feature flags
#![doc = document_features::document_features!()]
#![deny(clippy::all)]
#![deny(clippy::missing_docs_in_private_items)]

#[cfg(feature = "alloc")]
#[cfg_attr(test, macro_use)]
pub extern crate alloc;
#[cfg(any(feature = "std", test))]
extern crate std;

pub mod dense_map;
mod error;
pub mod handle;
#[cfg(feature = "alloc")]
pub mod key_set;
mod keys;
#[cfg(feature = "alloc")]
pub mod map;
mod range;
#[cfg(feature = "alloc")]
pub mod secondary_map;
pub mod sparse_map;
pub mod tiny_vec;

#[cfg(feature = "alloc")]
pub use dense_map::{HeapSealedTinyMap, HeapTinyMapBuilder};
pub use dense_map::{
    SealedTinyMap, TinyMapBuilder, TinyMapMut, TinyMapRef, TinyMapSpanMut, TinyMapSpanRef,
};
pub use error::TinyMapError;
pub use handle::{Handle, HandleTable, LinkedHandleTable};
#[cfg(feature = "alloc")]
pub use key_set::KeySet;
pub use keys::Keys;
#[cfg(feature = "alloc")]
pub use map::{CapacityError, TinyMap, TinyMapView};
pub use range::{IndexSpan, SliceRange};
#[cfg(feature = "alloc")]
pub use secondary_map::TinySecondaryMap;
pub use sparse_map::{
    BorrowedSecondaryStorage, InlineSecondaryStorage, SealedTinySecondaryMap,
    TinySecondaryMapBuilder, TinySecondaryMapMut, TinySecondaryMapRef, TinySecondaryMapSpanMut,
    TinySecondaryMapSpanRef,
};
#[cfg(feature = "alloc")]
pub use sparse_map::{HeapSealedTinySecondaryMap, HeapTinySecondaryMapBuilder};
pub use tiny_vec::{BorrowedStorage, InlineStorage, TinyVecBuilder};

/// A key that identifies a value by its dense table index.
pub trait Key: From<usize> + Copy + Ord {
    /// The greatest length of a table this key can index.
    const MAX_LEN: usize = usize::MAX;

    /// Returns this key's table index.
    fn index(&self) -> usize;
}

/// Defines a dense key with const-capable, same-domain comparisons.
///
/// Equality and ordering require keys from the same domain:
///
/// ```compile_fail,E0308
/// boomerang_tinymap::key_type!(ReactorIndex);
/// boomerang_tinymap::key_type!(ActionIndex);
/// const SAME: bool = ReactorIndex::new(0).const_eq(ActionIndex::new(0));
/// ```
///
/// ```compile_fail,E0308
/// boomerang_tinymap::key_type!(ReactorIndex);
/// boomerang_tinymap::key_type!(ActionIndex);
/// const ORDER: core::cmp::Ordering = ReactorIndex::new(0).const_cmp(ActionIndex::new(0));
/// ```
#[macro_export]
macro_rules! key_type {
    ($(#[$outer:meta])* $vis:vis $name:ident) => {
        $(#[$outer])*
        #[doc = concat!("A u32-backed dense key named [`", stringify!($name), "`].")]
        #[derive(Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        #[repr(transparent)]
        $vis struct $name(#[doc = "Dense index in this key domain."] u32);

        impl $name {
            /// Creates a key from its u32 representation.
            pub const fn new(value: u32) -> Self {
                Self(value)
            }

            /// Returns this key's u32 representation.
            pub const fn as_u32(self) -> u32 {
                self.0
            }

            /// Compares keys for equality in a const context.
            #[allow(dead_code)]
            pub const fn const_eq(self, other: Self) -> bool {
                self.0 == other.0
            }

            /// Compares key order in a const context.
            #[allow(dead_code)]
            pub const fn const_cmp(self, other: Self) -> ::core::cmp::Ordering {
                if self.0 < other.0 {
                    ::core::cmp::Ordering::Less
                } else if self.0 > other.0 {
                    ::core::cmp::Ordering::Greater
                } else {
                    ::core::cmp::Ordering::Equal
                }
            }
        }

        impl $crate::Key for $name {
            /// Maximum element count supported by this key representation.
            const MAX_LEN: usize = if usize::BITS > u32::BITS {
                u32::MAX as usize + 1
            } else {
                usize::MAX
            };

            /// Returns the dense storage index.
            #[inline]
            fn index(&self) -> usize {
                self.0 as usize
            }
        }

        impl ::core::convert::From<usize> for $name {
            /// Creates a key or panics when the index exceeds the u32 range.
            #[inline]
            fn from(value: usize) -> Self {
                match <u32 as ::core::convert::TryFrom<usize>>::try_from(value) {
                    Ok(value) => Self(value),
                    Err(_) => panic!("dense key index exceeds u32 range"),
                }
            }
        }

        impl ::core::fmt::Debug for $name {
            /// Writes the key type and dense index.
            fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                write!(f, "{}({})", stringify!($name), self.0)
            }
        }

        impl ::core::fmt::Display for $name {
            /// Writes the key type and dense index.
            fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                write!(f, "{}({})", stringify!($name), self.0)
            }
        }

        $crate::__key_type_from_str!($name);
    };
}

#[cfg(feature = "alloc")]
#[doc(hidden)]
#[macro_export]
macro_rules! __key_type_from_str {
    ($name:ident) => {
        impl ::core::str::FromStr for $name {
            /// Owned description of an invalid key representation.
            type Err = $crate::alloc::string::String;

            /// Parses the key type and its parenthesized u32 index.
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                /// Type prefix required before the numeric index.
                const PREFIX: &str = concat!(stringify!($name), "(");
                if s.starts_with(PREFIX) && s.ends_with(')') {
                    let inner = &s[PREFIX.len()..s.len() - 1];
                    inner.parse::<u32>().map(Self).map_err(|_| {
                        $crate::alloc::format!("Failed to parse inner value: {}", inner)
                    })
                } else {
                    Err($crate::alloc::format!(
                        "Invalid format for {}: {}",
                        stringify!($name),
                        s
                    ))
                }
            }
        }
    };
}

#[cfg(not(feature = "alloc"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __key_type_from_str {
    ($name:ident) => {};
}

key_type!(pub DefaultKey);

#[cfg(all(test, feature = "alloc"))]
mod tests {
    use super::*;
    use std::{str::FromStr, string::ToString};

    #[test]
    fn test_key_type() {
        let key = DefaultKey(42);
        assert_eq!(key.index(), 42);
        assert_eq!(DefaultKey::from(42), key);
        assert_eq!(key.to_string(), "DefaultKey(42)");
        assert_eq!(DefaultKey::from_str("DefaultKey(42)").unwrap(), key);
    }
}
