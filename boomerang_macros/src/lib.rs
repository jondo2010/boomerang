//! Derive reactor interfaces and validate reaction methods.
#![deny(clippy::missing_docs_in_private_items)]

mod authoring;

/// Visit the named fields of a public port group in declaration order.
/// Derive `Default` separately for groups that use default construction.
#[proc_macro_derive(Interface)]
pub fn derive_interface(input: proc_macro::TokenStream) -> proc_macro::TokenStream {
    authoring::resources(syn::parse_macro_input!(input), true)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Use `#[default(expr)]` on a field to generate `Default` for the resource group.
/// Other fields use `Default::default()`. Omit a separate `Default` derive in this case.
/// Visit private resources. Use `#[mode(State::Active)]` for mode-local fields.
#[proc_macro_derive(Resources, attributes(mode, default))]
pub fn derive_resources(input: proc_macro::TokenStream) -> proc_macro::TokenStream {
    authoring::resources(syn::parse_macro_input!(input), false)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Declare default resources. Set associated types with
/// `#[reactor(interface = Ports, resources = Local, config = Settings)]`.
/// Omitted types default to `()`. Implement `Reactor` manually for custom configuration.
/// Use `#[default(expr)]` on a state field to generate `Default` for the struct.
/// Other fields use `Default::default()`.
#[proc_macro_derive(Reactor, attributes(reactor, default))]
pub fn derive_reactor(input: proc_macro::TokenStream) -> proc_macro::TokenStream {
    authoring::reactor(syn::parse_macro_input!(input))
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Describe and dispatch the `#[reaction]` methods of one inherent impl.
/// Use `#[reactions(Declaration)]` when the declaration differs from the state.
/// With unit configuration and no constructor, reactions use the state’s `Default` implementation.
/// Mark a constructor with `#[init]` or `#[init(fallible)]` for a result.
/// For a handwritten `Initialize` impl, put `#[init(manual)]` below `#[reactions]` on the impl block.
/// Attach a named start deadline with `#[deadline(limit, handler)]` or
/// `#[deadline(limit, policy = Skip)]`. A miss invokes the handler instead of the body.
/// `Skip` omits the invocation. `Fault` reports a deadline failure.
/// `ExecuteLate` requires explicit permission from the compilation profile.
/// The default live and generated profiles reject late execution.
#[proc_macro_attribute]
pub fn reactions(
    args: proc_macro::TokenStream,
    input: proc_macro::TokenStream,
) -> proc_macro::TokenStream {
    authoring::expand(
        args,
        syn::parse_macro_input!(input),
        authoring::Output::Executable,
    )
    .unwrap_or_else(syn::Error::into_compile_error)
    .into()
}

/// Describe reactions on the declaration without emitting target state references or method bodies.
#[proc_macro_attribute]
pub fn reaction_metadata(
    args: proc_macro::TokenStream,
    input: proc_macro::TokenStream,
) -> proc_macro::TokenStream {
    authoring::expand(
        args,
        syn::parse_macro_input!(input),
        authoring::Output::Metadata,
    )
    .unwrap_or_else(syn::Error::into_compile_error)
    .into()
}

/// Keep a shared declaration method only on the topology construction host.
#[proc_macro_attribute]
pub fn builder_only(
    _: proc_macro::TokenStream,
    input: proc_macro::TokenStream,
) -> proc_macro::TokenStream {
    let item = proc_macro2::TokenStream::from(input);
    match authoring::api() {
        Ok(api) => quote::quote!(#api::__builder_items!{#item}).into(),
        Err(error) => error.into_compile_error().into(),
    }
}
