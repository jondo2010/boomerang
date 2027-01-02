//! Owned typed native input rejection outside machine mutation.
use crate::error::{AdmissionError, ExecutionError};
use thiserror::Error;

/// The boundary that rejected a between-turn native input.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum InputError {
    /// Execution already failed independently of ordinary admission closure.
    #[error("execution failed: {0}")]
    Failed(#[doc = "Retained first failure."] ExecutionError),
    /// Serialized reservation or publication failed.
    #[error("{0}")]
    Admission(#[doc = "Bounded admission cause."] AdmissionError),
    /// Timestamp sampling failed after reservation.
    #[error("input clock failed: {0}")]
    Clock(#[doc = "Original clock failure."] ExecutionError),
    /// Concrete payload storage rejected ownership.
    #[error("input payload rejected: {0}")]
    Payload(#[doc = "Original payload storage failure."] ExecutionError),
}

/// Native rejection returns the exact caller-owned value without a Clone requirement.
#[derive(Debug, Error)]
#[error("native input rejected: {cause}")]
pub struct InputRejection<T> {
    /// Structured failure at the admission, clock, or storage boundary.
    pub cause: InputError,
    /// Original typed value retained by the caller.
    pub value: T,
}

/// Platform transport used by compiler-generated external input exports.
///
/// Platform adapters implement this trait; generated code selects the concrete action and value variant.
/// The endpoint owns its clock access and follows the platform's input acceptance contract.
/// Rejection returns the original value without cloning it.
pub trait InputEndpoint {
    /// Concrete owned ingress value selected by the destination's generated bindings.
    type Value;

    /// Returns whether the deployment completed successful startup and released external input access.
    /// A later execution failure does not reverse that completed startup milestone.
    fn is_ready(&self) -> bool;

    /// Submits `value` to compiled `action` through the platform's timestamp and admission protocol.
    /// Before startup release, submission rejects the original value with closed admission.
    fn submit(
        &mut self,
        action: boomerang_runtime_types::image::ActionIndex,
        value: Self::Value,
    ) -> Result<(), InputRejection<Self::Value>>;
}

/// Typed payload operations for one compiled native action destination.
///
/// `boomerang_codegen` implements this trait on `ApplicationBindings` for each supported physical action.
/// The const `ACTION` argument identifies that action in the compiled Enclave image.
/// Separate action indices distinguish destinations whose Rust payload types are equal.
/// The runtime performs admission, timestamp sampling, cancellation, and wake publication.
pub trait InputBinding<const ACTION: u32> {
    /// Concrete payload accepted by this action.
    type Value;
    /// Accept a value into the binding-owned pool or return the same owned value.
    fn insert_input(
        &mut self,
        value: Self::Value,
    ) -> Result<crate::storage::PayloadHandle, (ExecutionError, Self::Value)>;
    /// Recover a value after failed publication of its freshly inserted handle.
    ///
    /// The runtime passes only a handle returned by this binding's preceding successful insertion.
    fn take_input(&mut self, payload: crate::storage::PayloadHandle) -> Self::Value;
}

/// The live inbox can insert payloads without access to callback state.
#[cfg(feature = "hosted-storage")]
pub trait LiveInputBinding {
    /// Value accepted by the running application.
    type Value;
    /// Host storage for the input payloads.
    type Rows: crate::storage::TableStorage<
        crate::storage::PayloadSlot,
        crate::storage::Slot<Self::Value>,
    >;
    /// Borrow the input pool between batches.
    fn input_pool(&mut self) -> &mut crate::storage::PayloadPool<Self::Value, Self::Rows>;
}
