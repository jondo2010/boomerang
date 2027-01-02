//! Syntax shared by metadata and executable expansion.
use super::{path::ResourcePath, take};
use proc_macro2::Span;
use syn::{
    parse::{Parse, ParseStream},
    punctuated::Punctuated,
    spanned::Spanned,
    Attribute, Error, FnArg, Ident, ImplItemFn, LitInt, Meta, Path, Result, Token, Type,
};

/// Associated types from the reactor attribute.
#[derive(attribute_derive::FromAttr)]
#[attribute(ident = reactor)]
pub struct ReactorOptions {
    /// Public port bundle for the reactor.
    pub interface: Option<Type>,
    /// Private resource bundle for this declaration.
    pub resources: Option<Type>,
    /// Configuration type for state initialization.
    pub config: Option<Type>,
}
/// Start deadline and the response to a missed limit.
pub struct Deadline {
    /// Resource that supplies the time limit.
    pub limit: ResourcePath,
    /// Action to take when the reaction misses its deadline.
    pub on_miss: OnMiss,
}
/// Choice between a custom callback and a built-in deadline policy.
pub enum OnMiss {
    /// Invoke the named method on a deadline miss.
    Handler(Ident),
    /// Apply the specified runtime policy.
    Policy(Ident),
}
impl Parse for Deadline {
    fn parse(input: ParseStream) -> Result<Self> {
        let limit = input.parse()?;
        input.parse::<Token![,]>()?;
        let name: Ident = input.parse()?;
        let on_miss = if name == "policy" && input.peek(Token![=]) {
            input.parse::<Token![=]>()?;
            let policy: Ident = input.parse()?;
            if !matches!(
                policy.to_string().as_str(),
                "Skip" | "ExecuteLate" | "Fault"
            ) {
                return Err(Error::new_spanned(
                    policy,
                    "expected Skip, ExecuteLate or Fault",
                ));
            }
            OnMiss::Policy(policy)
        } else {
            OnMiss::Handler(name)
        };
        input.parse::<Option<Token![,]>>()?;
        Ok(Self { limit, on_miss })
    }
}
/// Resource selection rule for one method parameter.
pub enum Binding {
    /// Select a compatible resource from the parameter type.
    Infer,
    /// Bind the resource as a reaction trigger.
    Trigger(ResourcePath),
    /// Read the selected resource without adding a trigger.
    Read(ResourcePath),
    /// Publish a value to the selected port.
    Write(ResourcePath),
    /// Schedule the selected action.
    Schedule(ResourcePath),
    /// Request entry into the target mode with reset semantics.
    Reset(Path),
    /// Request entry into the target mode with history semantics.
    History(Path),
}
impl Binding {
    /// Extract one binding attribute and preserve unrelated attributes.
    fn extract(attrs: &mut Vec<Attribute>) -> Result<(Self, Span)> {
        let mut binding = None;
        let mut rest = Vec::new();
        for attr in attrs.drain(..) {
            let path = attr.path();
            let parsed = if path.is_ident("trigger") {
                Self::Trigger(attr.parse_args()?)
            } else if path.is_ident("read") {
                Self::Read(attr.parse_args()?)
            } else if path.is_ident("write") {
                Self::Write(attr.parse_args()?)
            } else if path.is_ident("schedule") {
                Self::Schedule(attr.parse_args()?)
            } else if path.is_ident("reset") {
                Self::Reset(attr.parse_args()?)
            } else if path.is_ident("history") {
                Self::History(attr.parse_args()?)
            } else {
                rest.push(attr);
                continue;
            };
            if binding.replace((parsed, path.span())).is_some() {
                return Err(Error::new_spanned(attr, "conflicting bindings"));
            }
        }
        *attrs = rest;
        Ok(binding.unwrap_or_else(|| (Self::Infer, Span::call_site())))
    }
}
/// One argument with the source location of its binding attribute.
pub struct Parameter {
    /// Authored parameter type.
    pub ty: Type,
    /// Access selection for this parameter.
    pub binding: Binding,
    /// The annotation name identifies the corresponding binding in the generated signature.
    pub span: Span,
    /// Source name for the generated argument index.
    pub label: Option<Ident>,
}
/// The return type determines whether an effect reports a driver outcome.
pub enum Effect {
    /// The reaction returns unit.
    Unsupervised,
    /// The reaction returns a driver report.
    Supervised,
}
/// Parsed callback signature shared by both expansion paths.
pub struct Reaction {
    /// Whether the method handles a missed deadline.
    pub handler: bool,
    /// Method identifier for the generated call.
    pub id: Ident,
    /// Whether the receiver requires exclusive access.
    pub mutable: bool,
    /// Attribute names that identify the corresponding fields in the generated signature.
    pub annotations: Vec<Ident>,
    /// Explicit activation paths from the reaction attribute.
    pub triggers: Vec<ResourcePath>,
    /// Ordering key for callbacks in the same reactor.
    pub priority: i32,
    /// Optional start limit and response policy.
    pub deadline: Option<Deadline>,
    /// Whether the method declares external effects.
    pub effect: Option<Effect>,
    /// Optional mode that enables the callback.
    pub mode: Option<Path>,
    /// Parameter types, binding rules and optional display names in signature order.
    pub params: Vec<Parameter>,
}
/// Method that constructs the target state from configuration.
pub struct Initializer {
    /// Location of the constructor annotation.
    pub span: Span,
    /// Name of the constructor method.
    pub id: Ident,
    /// Whether the constructor returns a result.
    pub fallible: bool,
    /// Position of the optional execution clock among the sender arguments.
    pub clock: Option<usize>,
    /// Physical actions requested after the configuration parameter.
    pub senders: Vec<(ResourcePath, Type)>,
}
/// Role of a method in the generated reactor API.
pub enum Method {
    /// Construct reactor state from the supplied configuration.
    Init(Initializer),
    /// Handle a reaction or a missed deadline.
    Callback(Box<Reaction>),
}
/// Extract callback or initializer metadata from a method with authoring attributes.
pub fn parse_method(
    method: &mut ImplItemFn,
    handler: bool,
    deadline: Option<Deadline>,
    annotations: Vec<Ident>,
) -> Result<Option<Method>> {
    let id = method.sig.ident.clone();
    let reaction = take(&mut method.attrs, "reaction")?;
    let init = take(&mut method.attrs, "init")?;
    if reaction.is_none() && deadline.is_some() {
        return Err(Error::new_spanned(
            id,
            "only a reaction can declare a deadline",
        ));
    }
    if handler && reaction.is_some() {
        return Err(Error::new_spanned(id, "handler cannot be a reaction"));
    }
    if !handler && reaction.is_none() && init.is_none() {
        return Ok(None);
    }
    super::validate::signature(method)?;
    if let Some(attr) = init {
        if handler || reaction.is_some() {
            return Err(Error::new_spanned(
                attr,
                "expected a single dedicated initializer",
            ));
        }
        if method.sig.receiver().is_some() || method.sig.inputs.is_empty() {
            return Err(Error::new_spanned(
                &method.sig,
                "expected one configuration argument",
            ));
        }
        let fallible = !matches!(attr.meta, Meta::Path(_));
        if fallible && attr.parse_args::<Ident>()? != "fallible" {
            return Err(Error::new_spanned(
                attr,
                "expected #[init] or #[init(fallible)]",
            ));
        }
        let mut clock = None;
        let mut senders = Vec::new();
        for arg in method.sig.inputs.iter_mut().skip(1) {
            let FnArg::Typed(arg) = arg else {
                unreachable!()
            };
            if let Some(attr) = take(&mut arg.attrs, "clock")? {
                if !matches!(attr.meta, Meta::Path(_)) || clock.replace(senders.len()).is_some() {
                    return Err(Error::new_spanned(attr, "expected a single #[clock]"));
                }
                continue;
            }
            let attr = take(&mut arg.attrs, "sender")?.ok_or_else(|| {
                Error::new_spanned(&arg.ty, "expected #[sender(action)] or #[clock]")
            })?;
            senders.push((attr.parse_args()?, (*arg.ty).clone()));
        }
        return Ok(Some(Method::Init(Initializer {
            span: attr.path().span(),
            id,
            fallible,
            clock,
            senders,
        })));
    }
    let mutable = method
        .sig
        .receiver()
        .filter(|r| r.reference.is_some() && r.colon_token.is_none())
        .ok_or_else(|| Error::new_spanned(&method.sig, "expected &self or &mut self"))?
        .mutability
        .is_some();
    let triggers = match reaction {
        Some(attr) if !matches!(attr.meta, Meta::Path(_)) => attr
            .parse_args_with(Punctuated::<ResourcePath, Token![,]>::parse_terminated)?
            .into_iter()
            .collect(),
        _ => Vec::new(),
    };
    let priority = take(&mut method.attrs, "priority")?
        .map(|a| a.parse_args::<LitInt>()?.base10_parse())
        .transpose()?
        .unwrap_or(0);
    let effect = take(&mut method.attrs, "effect")?
        .map(|attr| {
            let unit = match &method.sig.output {
                syn::ReturnType::Default => true,
                syn::ReturnType::Type(_, ty) => {
                    matches!(ty.as_ref(), Type::Tuple(t) if t.elems.is_empty())
                }
            };
            if !matches!(attr.meta, Meta::Path(_)) {
                return Err(Error::new_spanned(attr, "use #[effect] without arguments"));
            }
            Ok(if unit {
                Effect::Unsupervised
            } else {
                Effect::Supervised
            })
        })
        .transpose()?;
    let mode = take(&mut method.attrs, "mode")?
        .map(|attr| attr.parse_args())
        .transpose()?;
    let mut params = Vec::new();
    for input in &mut method.sig.inputs {
        if let FnArg::Typed(param) = input {
            let label = match param.pat.as_ref() {
                syn::Pat::Ident(pat) => Some(pat.ident.clone()),
                _ => None,
            };
            let (binding, span) = Binding::extract(&mut param.attrs)?;
            params.push(Parameter {
                ty: (*param.ty).clone(),
                binding,
                span,
                label,
            });
        }
    }
    Ok(Some(Method::Callback(Box::new(Reaction {
        handler,
        id,
        mutable,
        annotations,
        triggers,
        priority,
        deadline,
        effect,
        mode,
        params,
    }))))
}
