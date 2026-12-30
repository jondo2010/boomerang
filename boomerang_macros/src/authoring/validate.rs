//! Check the complete impl before emitting any signatures or calls.
use super::{syntax::*, take};
use std::collections::BTreeMap;
use syn::{Error, ImplItem, ImplItemFn, ItemImpl, Result};

/// Reject conditional, asynchronous, unsafe or generic callback methods.
pub fn signature(method: &ImplItemFn) -> Result<()> {
    if let Some(attr) = method
        .attrs
        .iter()
        .find(|a| a.path().is_ident("cfg") || a.path().is_ident("cfg_attr"))
    {
        return Err(Error::new_spanned(
            attr,
            "conditional callback attributes are unsupported",
        ));
    }
    let sig = &method.sig;
    if sig.asyncness.is_some() || sig.unsafety.is_some() || !sig.generics.params.is_empty() {
        return Err(Error::new_spanned(
            sig,
            "expected a safe, synchronous, non-generic method",
        ));
    }
    Ok(())
}
/// Validated methods from one inherent implementation.
pub struct Model {
    /// Optional constructor for the target state.
    pub init: Option<Initializer>,
    /// Callbacks and deadline handlers in declaration order.
    pub reactions: Vec<Reaction>,
}
/// Check method declarations and resolve deadline handler references.
pub fn analyze(item: &mut ItemImpl) -> Result<Model> {
    if item.trait_.is_some() {
        return Err(Error::new_spanned(
            &item.self_ty,
            "expected an inherent impl",
        ));
    }
    let mut errors: Option<Error> = None;
    let mut report = |error| match &mut errors {
        Some(old) => old.combine(error),
        None => errors = Some(error),
    };
    let mut handlers = BTreeMap::new();
    let mut methods = Vec::new();
    for entry in &mut item.items {
        let ImplItem::Fn(method) = entry else {
            continue;
        };
        // Preserve the source locations before removing the helper attributes.
        let annotations = method
            .attrs
            .iter()
            .filter_map(|attr| attr.path().get_ident().cloned())
            .collect();
        let deadline = take(&mut method.attrs, "deadline")
            .and_then(|a| a.map(|a| a.parse_args::<Deadline>()).transpose());
        let deadline = match deadline {
            Ok(d) => d,
            Err(e) => {
                report(e);
                continue;
            }
        };
        if let Some(Deadline {
            on_miss: OnMiss::Handler(handler),
            ..
        }) = &deadline
        {
            if handlers
                .insert(handler.to_string(), handler.clone())
                .is_some()
            {
                report(Error::new_spanned(
                    handler,
                    "expected a unique deadline handler",
                ));
            }
        }
        methods.push((method, deadline, annotations));
    }
    let mut model = Model {
        init: None,
        reactions: Vec::new(),
    };
    for (method, deadline, annotations) in methods {
        let handler = handlers.remove(&method.sig.ident.to_string()).is_some();
        match parse_method(method, handler, deadline, annotations) {
            Ok(Some(Method::Init(i))) if model.init.is_some() => report(Error::new_spanned(
                i.id,
                "expected a single dedicated initializer",
            )),
            Ok(Some(Method::Init(i))) => model.init = Some(i),
            Ok(Some(Method::Callback(row))) => {
                // Expose small reactions to generated adapters so Rust can eliminate frame borrows.
                if !method
                    .attrs
                    .iter()
                    .any(|attr| attr.path().is_ident("inline"))
                {
                    method.attrs.push(syn::parse_quote!(#[inline]));
                }
                model.reactions.push(*row);
            }
            Ok(None) => (),
            Err(error) => report(error),
        }
    }
    for handler in handlers.values() {
        report(Error::new_spanned(handler, "unknown deadline handler"))
    }
    errors.map_or(Ok(model), Err)
}
