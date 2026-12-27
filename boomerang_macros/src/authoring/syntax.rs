//! Syntax shared by metadata and executable expansion.
use super::{path::ResourcePath, take};
use syn::{
    parse::{Parse, ParseStream},
    punctuated::Punctuated,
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
    fn extract(attrs: &mut Vec<Attribute>) -> Result<Self> {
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
            if binding.replace(parsed).is_some() {
                return Err(Error::new_spanned(attr, "conflicting bindings"));
            }
        }
        *attrs = rest;
        Ok(binding.unwrap_or(Self::Infer))
    }
}
/// A bare unit-returning effect opts out of driver confirmation.
pub enum Effect {
    /// The reaction returns unit.
    Unsupervised,
    /// The reaction returns a driver report at this point.
    Supervised(Ident),
}
/// Parsed callback signature shared by both expansion paths.
pub struct Reaction {
    /// Whether the method handles a missed deadline.
    pub handler: bool,
    /// Method identifier for the generated call.
    pub id: Ident,
    /// Whether the receiver requires exclusive access.
    pub mutable: bool,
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
    /// Parameter types and binding rules in signature order.
    pub params: Vec<(Type, Binding)>,
}
/// Method that constructs the target state from configuration.
pub struct Initializer {
    /// Name of the constructor method.
    pub id: Ident,
    /// Whether the constructor returns a result.
    pub fallible: bool,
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
        if method.sig.receiver().is_some() || method.sig.inputs.len() != 1 {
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
        return Ok(Some(Method::Init(Initializer { id, fallible })));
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
            if matches!(attr.meta, Meta::Path(_)) {
                if unit {
                    return Ok(Effect::Unsupervised);
                }
                return Ok(Effect::Supervised(Ident::new("DriverDefined", id.span())));
            }
            if unit {
                return Err(Error::new_spanned(
                    attr,
                    "a named commitment point requires a driver outcome",
                ));
            }
            attr.parse_args::<Ident>().map(Effect::Supervised)
        })
        .transpose()?;
    let mode = take(&mut method.attrs, "mode")?
        .map(|attr| attr.parse_args())
        .transpose()?;
    let mut params = Vec::new();
    for input in &mut method.sig.inputs {
        if let FnArg::Typed(param) = input {
            params.push(((*param.ty).clone(), Binding::extract(&mut param.attrs)?));
        }
    }
    Ok(Some(Method::Callback(Box::new(Reaction {
        handler,
        id,
        mutable,
        triggers,
        priority,
        deadline,
        effect,
        mode,
        params,
    }))))
}
