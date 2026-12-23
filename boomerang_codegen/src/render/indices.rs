//! Typed names for compiled image keys in generated Rust.
use boomerang_runtime_types::image::*;
use proc_macro2::{Ident, TokenStream};
use quote::{format_ident, quote};
use std::collections::BTreeSet;

/// Each domain selects its generated constant name and Rust type.
pub(crate) trait ImageKey: Copy {
    /// Constant name prefix for this index domain.
    const PREFIX: &'static str;
    /// Rust type name for the generated index constructor.
    const TYPE: &'static str;
    /// Return the numeric index for generated Rust.
    fn raw(self) -> u32;

    /// Combine the domain prefix and numeric index into a constant name.
    fn name(self) -> Ident {
        format_ident!("{}_{}", Self::PREFIX, self.raw())
    }
}

/// Associate each image index type with its constant prefix and optional local helper.
macro_rules! domains {
    ($(($ty:ident, $prefix:literal $(, $local:ident)?)),* $(,)?) => {
        $(
            impl ImageKey for $ty {
                const PREFIX: &'static str = $prefix;
                const TYPE: &'static str = stringify!($ty);

                fn raw(self) -> u32 { self.as_u32() }
            }

            $(
                pub(crate) fn $local(key: $ty) -> TokenStream {
                    KeySpace::local().key(key)
                }
            )?
        )*
    };
}

domains! {
    (ReactorIndex, "REACTOR", reactor),
    (ReactionIndex, "REACTION", reaction),
    (PortIndex, "PORT", port),
    (ActionIndex, "ACTION", action),
    (ModeIndex, "MODE", mode),
    (RouteIndex, "ROUTE", route),
    (ScopeIndex, "SCOPE"),
    (BindingSlotIndex, "BINDING"),
    (ActionSlotIndex, "ACTION_SLOT"),
    (StateSlotIndex, "STATE_SLOT"),
    (FederateIndex, "FEDERATE"),
    (FlowIndex, "FLOW"),
    (PhysicalBoundaryIndex, "PHYSICAL_BOUNDARY"),
    (CodecCapabilityIndex, "CODEC"),
    (TransportCapabilityIndex, "TRANSPORT"),
}

/// Generated tables use a namespace. The canonical fingerprint retains inline constructors.
pub(crate) enum KeySpace {
    /// Refer to constants inside the selected module.
    Named(Ident),
    /// Construct indices directly in the canonical fingerprint input.
    Inline,
}

impl KeySpace {
    /// Select the local keys module for generated references.
    pub(crate) fn local() -> Self {
        Self::Named(format_ident!("keys"))
    }

    /// Emit a typed constructor or a reference to a named key.
    pub(crate) fn key<K: ImageKey>(&self, key: K) -> TokenStream {
        match self {
            Self::Named(module) => {
                let name = key.name();
                quote!(#module::#name)
            }
            Self::Inline => {
                let ty = format_ident!("{}", K::TYPE);
                let raw = key.raw();
                quote!(#ty::new(#raw))
            }
        }
    }

    /// Wrap an optional key in its generated Rust option variant.
    pub(crate) fn optional<K: ImageKey>(&self, key: Option<K>) -> TokenStream {
        key.map_or_else(
            || quote!(None),
            |key| {
                let key = self.key(key);
                quote!(Some(#key))
            },
        )
    }

    /// Wrap nonempty declarations in the selected namespace.
    pub(crate) fn module(&self, constants: TokenStream, visibility: TokenStream) -> TokenStream {
        let Self::Named(module) = self else {
            return TokenStream::new();
        };
        if constants.is_empty() {
            return TokenStream::new();
        }
        quote! {
            #[allow(dead_code)]
            #visibility mod #module { use super::*; #constants }
        }
    }

    /// Collect the typed key constants for one enclave image.
    pub(super) fn enclave_keys(
        &self,
        image: &EnclaveImage<'_>,
        enclave: Option<EnclaveIndex>,
        visibility: TokenStream,
    ) -> TokenStream {
        let constants = [
            declarations(image.reactions.keys()),
            declarations(image.actions.keys()),
            declarations(image.ports.keys()),
            declarations(image.routes.keys()),
            declarations(image.modes.keys()),
            declarations(image.reactors.keys()),
            declarations(image.scopes.keys()),
            declarations(image.required_bindings.keys()),
            declarations(
                image
                    .reactors
                    .values()
                    .map(|r| r.state_slot())
                    .collect::<BTreeSet<_>>(),
            ),
            declarations(
                image
                    .actions
                    .values()
                    .map(|a| a.storage_slot())
                    .collect::<BTreeSet<_>>(),
            ),
            enclave
                .map(|key| {
                    let raw = key.as_u32();
                    quote!(pub(super) const ENCLAVE: EnclaveIndex = EnclaveIndex::new(#raw);)
                })
                .unwrap_or_default(),
        ]
        .into_iter()
        .collect();
        self.module(constants, visibility)
    }
}

/// Emit typed constants for the supplied index values.
pub(crate) fn declarations<K: ImageKey>(keys: impl IntoIterator<Item = K>) -> TokenStream {
    let ty = format_ident!("{}", K::TYPE);
    keys.into_iter()
        .map(|key| {
            let name = key.name();
            let raw = key.raw();
            quote!(pub(crate) const #name: #ty = #ty::new(#raw);)
        })
        .collect()
}
