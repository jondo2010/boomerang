//! Parse a field path without accepting other Rust expressions.
use syn::{
    bracketed,
    parse::{Parse, ParseStream},
    Ident, LitInt, Result, Token,
};
/// Explicit resource selector with named fields and literal bank indices.
pub struct ResourcePath {
    /// First field in the selector.
    root: Ident,
    /// Remaining selection steps in source order.
    tail: Vec<Segment>,
}
/// One step below the root field.
enum Segment {
    /// Select a nested field by name.
    Field(Ident),
    /// Select a bank member by its zero-based position.
    Index(usize),
}
impl Parse for ResourcePath {
    fn parse(input: ParseStream) -> Result<Self> {
        let invalid = || input.error("expected a resource path such as ports[0].value");
        let root = input.parse().map_err(|_| invalid())?;
        let mut tail = Vec::new();
        while !input.is_empty() && !input.peek(Token![,]) {
            if input.peek(Token![.]) {
                input.parse::<Token![.]>()?;
                tail.push(Segment::Field(input.parse().map_err(|_| invalid())?));
            } else if input.peek(syn::token::Bracket) {
                let contents;
                bracketed!(contents in input);
                let index = contents
                    .parse::<LitInt>()
                    .map_err(|_| invalid())?
                    .base10_parse()?;
                if !contents.is_empty() {
                    return Err(invalid());
                }
                tail.push(Segment::Index(index));
            } else {
                return Err(invalid());
            }
        }
        Ok(Self { root, tail })
    }
}
impl std::fmt::Display for ResourcePath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.root)?;
        for part in &self.tail {
            match part {
                Segment::Field(id) => write!(f, ".{id}")?,
                Segment::Index(i) => write!(f, "[{i}]")?,
            }
        }
        Ok(())
    }
}

use proc_macro2::{Span, TokenStream};
use quote::quote;

// Encode identifiers losslessly. Rust resolves the types on either side
// of each segment, including aliases from other crates.
/// Represent a field name as a tuple of byte types.
pub fn key(api: &TokenStream, id: &Ident) -> TokenStream {
    let name = id.to_string();
    let bytes = name.bytes();
    quote!((#(#api::check::Byte<#bytes>,)*))
}
impl ResourcePath {
    /// Locate the last named field for a selector diagnostic.
    pub fn span(&self) -> Span {
        self.tail
            .iter()
            .rev()
            .find_map(|s| match s {
                Segment::Field(id) => Some(id.span()),
                _ => None,
            })
            .unwrap_or(self.root.span())
    }
    /// Build nested selector types for compile-time access checks.
    pub fn selector(&self, api: &TokenStream) -> TokenStream {
        let mut tail = quote!(#api::check::End);
        for segment in self.tail.iter().rev() {
            tail = match segment {
                Segment::Field(id) => {
                    let k = key(api, id);
                    quote!(#api::check::Named<#k,#tail>)
                }
                Segment::Index(_) => quote!(#api::check::Index<#tail>),
            };
        }
        let k = key(api, &self.root);
        quote!(#api::check::Named<#k,#tail>)
    }
}
