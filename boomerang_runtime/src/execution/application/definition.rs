//! Concrete application types and metadata selected by compilation.

use crate::{
    error::ExecutionError,
    execution::{driver::Bindings, setup::BindingRegistry},
    sched::admission::AdmissionGate,
    storage::scheduler::SchedulerStorage,
    time::ExecutionEpoch,
};
use boomerang_runtime_types::image::LocalScheduleView;

/// Compiled metadata, storage constructors, and default types for one Enclave application.
///
/// `boomerang_codegen` implements this trait on the generated `Definition` type.
/// It also implements [`BindingRegistry`] on that type for callback-kind and route-type validation.
/// Implementations supply metadata and empty storage without invoking authored state factories.
/// Storage and admission constructors must use the same schedule and execution epoch.
///
/// [`super::ApplicationResources`] retains the prepared resources before authored state initialization.
/// Platform construction can wrap its gate or select adapted bindings without another definition.
/// [`super::instantiate`] uses these default types and initializes authored state after validation.
pub trait ApplicationDefinition: BindingRegistry + 'static {
    /// Static metadata instance used before application state exists.
    ///
    /// Generated definitions retain only type markers. Their static metadata instance creates no runtime resources.
    /// Preparation and deployment preflight borrow this same registry without constructing callback bindings.
    const REGISTRY: &'static Self;

    /// Canonical scheduler storage with independently sized domains.
    type Storage: SchedulerStorage;
    /// Default admission and publication backing, with its selected serialization mechanism.
    type Gate: AdmissionGate;
    /// Default callback state, payload pool, and command journal.
    type Bindings: Bindings<()>;

    /// Whether compilation authorized execute-late deadlines.
    const ALLOW_EXECUTE_LATE: bool;

    /// Return the checked image and local scheduling policies.
    fn schedule() -> LocalScheduleView<'static>;
    /// Construct empty scheduler storage without initializing application states.
    fn storage() -> Result<Self::Storage, ExecutionError>;
    /// Construct empty admission storage for the selected execution epoch.
    fn admission(
        local: LocalScheduleView<'static>,
        epoch: ExecutionEpoch,
    ) -> Result<Self::Gate, ExecutionError>;
}
