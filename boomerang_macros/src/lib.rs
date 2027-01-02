//! Derive reactor interfaces and validate reaction methods.
#![deny(clippy::missing_docs_in_private_items)]

mod authoring;

/// Declare the public ports of a reactor.
///
/// ```rust,ignore
/// #[derive(Default, Interface)]
/// struct Ports {
///     input: Input<u32>,
///     output: Output<u32>,
/// }
/// ```
///
/// Use `#[reactor(interface = Ports)]` on the reactor.
/// A parent can connect to the visible fields of this interface.
/// Use an array such as `[Input<u32>; 4]` for a fixed port bank.
/// Derive or implement `Default` to supply the initial port layout.
#[proc_macro_derive(Interface, attributes(interface))]
pub fn derive_interface(input: proc_macro::TokenStream) -> proc_macro::TokenStream {
    authoring::resources(syn::parse_macro_input!(input), true)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Declare a named group of private resources for a reactor.
///
/// ```rust,ignore
/// #[derive(Resources)]
/// struct Events {
///     #[default(Once(0))]
///     start: Once,
///     retry: Logical<u32>,
/// }
/// ```
///
/// Use `#[reactor(resources = Events)]` on the reactor.
/// The first `#[default(expr)]` generates a `Default` implementation.
/// Other fields use their type's default. Omit a separate `Default` derive in this case.
///
/// Use `#[mode(State::Active)]` on a field to limit it to one mode.
/// For a small group, use `#[resources(...)]` directly on the reactor.
#[proc_macro_derive(Resources, attributes(mode, default))]
pub fn derive_resources(input: proc_macro::TokenStream) -> proc_macro::TokenStream {
    authoring::resources(syn::parse_macro_input!(input), false)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Define the interface, private resources and configuration of a reactor.
/// The struct holds the reactor state.
/// Declare visible ports with `#[interface(...)]`. A parent cannot access private resources.
///
/// ```rust,ignore
/// #[derive(Default, Reactor)]
/// #[interface(input: Input<u32>, output: Output<u32>)]
/// #[children(gain: Gain = 2)]
/// #[resources(start: Once = Once(0), retry: Logical<u32>)]
/// #[connections(
///     connect(&ports.input, &children.gain.input),
///     connect(&children.gain.output, &ports.output),
/// )]
/// struct Pipeline;
/// ```
///
/// - `#[interface(name: Type)]` declares ports with the reactor's visibility. Each port uses its default value.
///   Use `#[reactor(interface = Ports)]` for a shared interface. Omit both forms for no ports.
/// - `#[reactor(config = Settings)]` sets the configuration type. It defaults to `()`.
/// - `#[children(name: Type = value)]` supplies a child configuration. Omit `= value` for `()`.
///   A fixed bank takes an array, as in `nodes: [Node; 2] = [0, 1]`.
/// - `#[resources(name: Type = expr)]` initializes a private resource. Omit the expression to use `Default`.
/// - `#[connections(...)]` accepts `connect` and `broadcast` expressions in order. Only the builder evaluates them.
///
/// Inline initializers can read the borrowed `config` and propagate errors with `?`.
/// Use `#[reactor(resources = Local)]` instead of the two inline lists for an explicit resource group.
///
/// Use `#[default(expr)]` on a state field to generate `Default` for the struct.
/// Other fields use their type's default. Add `#[reactions]` to the inherent impl.
#[proc_macro_derive(
    Reactor,
    attributes(reactor, default, interface, children, resources, connections)
)]
pub fn derive_reactor(input: proc_macro::TokenStream) -> proc_macro::TokenStream {
    authoring::reactor(syn::parse_macro_input!(input))
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Define the initializer and reactions of a reactor on one inherent impl.
///
/// ```rust,ignore
/// #[reactions]
/// impl Relay {
///     #[reaction]
///     fn send(
///         &self,
///         #[trigger(input)] value: &u32,
///         #[write(output)] mut out: Out<u32>,
///     ) -> ReactionResult {
///         out.set(*value)
///     }
/// }
/// ```
///
/// **Activation and bindings**
///
/// Use `#[reaction(startup)]`, `#[reaction(shutdown)]` or a resource path such as `#[reaction(tick)]`.
/// A bare `#[reaction]` needs an unambiguous trigger or an explicit `#[trigger(path)]`.
///
/// - `#[trigger(path)]` reads the resource and activates the reaction.
/// - `#[read(path)]` reads without adding a trigger.
/// - `#[write(path)]` selects an output or a direct child input.
/// - `#[schedule(path)]` selects an action.
/// - `#[reset(Mode::A)]` and `#[history(Mode::A)]` select mode transitions.
///
/// Omit a binding when only one local resource permits the requested access.
/// Always name child ports explicitly, as in `#[write(child.input)]`.
/// Parameter names do not select resources.
///
/// **Initialization**
///
/// Use `#[init]` for a constructor that takes the configuration and returns `Self`.
/// Use `#[init(fallible)]` for `Result<Self, Error>`.
/// Additional parameters use `#[sender(action)]` for physical action senders.
/// Hosted native initializers can request `#[clock] clock: ExecutionClock`.
/// Its elapsed time starts at the scheduler's logical zero.
/// Generated deployments reject clock initializers during metadata collection.
/// With unit configuration, the state can use `Default` without a constructor.
/// For a manual `Initialize` implementation, put `#[init(manual)]` below `#[reactions]` on the impl.
/// Use `#[reactions(Declaration)]` for a separate state implementation.
///
/// **Execution**
///
/// Use `#[mode(Mode::A)]` to restrict a reaction to a mode.
/// Use `#[priority(1)]` for explicit ordering or `#[effect]` to declare an external effect.
/// A missed start deadline runs the handler in `#[deadline(limit, handler)]` instead of the reaction.
/// With `#[deadline(limit, policy = Skip)]`, the runtime skips the reaction.
/// `Fault` reports a failure. `ExecuteLate` requires explicit permission from the compilation profile.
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

/// Describe reaction signatures on the build host without emitting executable method bodies.
///
/// Use `#[reaction_metadata(Declaration)]` when the target state type exists only on the target.
/// For multiple implementations, use `#[reaction_metadata(Declaration, Owner)]` to select the metadata owner.
/// Use the same triggers and parameter bindings as the target's `#[reactions]` impl.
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

/// Include an item only when Boomerang enables its topology builder.
///
/// Use this attribute on a manual `Reactor::connections` method shared with a portable target.
/// The facade selects the feature, so the consuming crate needs no local `builder` feature.
/// The `Reactor` derive already applies this rule to `#[connections(...)]`.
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

mod payload;

/// Assign a namespaced payload key. Use concrete wrappers for generic specializations.
/// The default key uses the Cargo package, relative module path, type name, and version.
/// Use `#[payload(key = "app/event/v1", persistent)]` to set a key and enable persistence.
#[proc_macro_derive(PortPayload, attributes(payload))]
pub fn derive_payload(input: proc_macro::TokenStream) -> proc_macro::TokenStream {
    payload::derive(syn::parse_macro_input!(input))
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}
