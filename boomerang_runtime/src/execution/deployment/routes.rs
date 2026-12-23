//! Platform destination lookup for compiler-selected local routes during initialization.
//!
//! The compiler already knows which Enclave receives each outbound port connection.
//! Generated `ApplicationBindings::bind_routes` uses [`RouteResolver`] to obtain that Enclave's concrete gate and signal.
//! Application startup supplies the resolver without selecting peer Enclaves or repeating port connections.
//!
//! Platform adapters implement the trait for their initialization context.
//! Hosted startup resolves prepared destinations from its immutable worker registry.
//! Constrained startup can resolve destinations from borrowed, statically allocated owners.
//! Neither the trait nor generated composition requires allocation, synchronization, or `Send`.
//!
//! Resolution occurs after all destinations prepare their resources and before reactions execute.
//! Generated publishers retain the returned handles and use them directly during execution.
//! They perform no further destination lookup.

use crate::{
    error::ExecutionError,
    execution::{application::ApplicationDefinition, failure::FailureSignal, ingress::IngressGate},
};

/// Resolves the prepared destination for compiler-selected Enclave definition `D`.
///
/// Platform adapters implement this trait; compiler-generated definitions do not.
/// Generated `bind_routes` methods select `D` from the compiled topology.
/// One resolver can implement this trait for several destination definitions with different concrete gate types.
/// Implementations must return handles for `D` in the current deployment and execution epoch.
/// They must reject a missing destination or incompatible image before authored reactions execute.
pub trait RouteResolver<D: ApplicationDefinition>
where
    D::Gate: IngressGate,
{
    /// Platform gate for the destination's generated ingress value type.
    type Gate: IngressGate<Value = <D::Gate as IngressGate>::Value>;
    /// Destination wake notification and retained failure access.
    type Signal: FailureSignal;

    /// Returns the destination's gate and signal after resource preparation.
    ///
    /// The returned handles retain or borrow their platform owners without copying application state or payloads.
    /// The caller retains these handles in its generated route publisher.
    ///
    /// # Errors
    ///
    /// Returns an execution error if the selected destination is absent, unprepared, or incompatible with `D`.
    fn resolve(&self) -> Result<(Self::Gate, Self::Signal), ExecutionError>;
}
