//! Bounded errors at setup, admission, time arithmetic, and execution boundaries.
//!
//! [`SetupError`] rejects an incompatible image or execution configuration before application initialization.
//! [`AdmissionError`] rejects a reservation or publication; the publication API returns rejected payload ownership.
//! [`ArithmeticError`] identifies an unrepresentable logical successor or delay.
//! [`ExecutionError`] reports failures from machine operations, storage, clocks, and effects.
//! The operation that returns it determines whether execution fails or the caller retains a recoverable resource failure.
//!
//! The machine and platform failure signal retain the first execution cause once failure enters their accounting.
//! An error does not undo known external commitments or release payload values by itself.
use thiserror::Error;

pub use boomerang_runtime_types::time::ArithmeticError;

/// A bounded runtime operation failure.
///
/// The returning operation defines whether this failure terminates execution.
/// For example, pool insertion returns capacity failure with the original value, while driver failure enters the machine's retained first-cause state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum ExecutionError {
    /// A required bounded resource has no free slot.
    #[error("capacity exhausted: {resource}")]
    Capacity {
        /// Exhausted resource.
        resource: &'static str,
    },
    /// An identity belongs to another execution or recycled slot.
    #[error("stale identity")]
    StaleIdentity,
    /// A slot generation has no successor.
    #[error("generation exhausted")]
    GenerationExhausted,
    /// A timing calculation or clock contract failed.
    #[error("timing failure")]
    Timing,
    /// The invocation or its commands violate a binding contract.
    #[error("invocation contract failed")]
    Invocation,
    /// A reaction returned an application diagnostic.
    #[error("reaction failed: {0}")]
    Callback(#[doc = "Original reaction message."] &'static str),
    /// An external effect failed or has an unknown result.
    #[error("effect outcome failed")]
    Effect,
    /// A configured start deadline selected the fault policy.
    #[error("start deadline missed: {reaction}")]
    Deadline {
        /// Reaction whose body did not execute.
        reaction: boomerang_runtime_types::image::ReactionIndex,
    },
    /// A platform supervisor reported failure.
    #[error("platform failure")]
    Platform,
}

/// A local setup rejection before payload initialization.
///
/// Image diagnostics borrow their source declarations; other variants identify a bounded resource or unsupported contract.
/// Preparation and machine construction return these errors without invoking application callbacks.
#[derive(Debug, Error)]
pub enum SetupError<'a> {
    /// Admission backing belongs to another image or execution epoch.
    #[error("admission backing identity mismatch")]
    AdmissionIdentity,
    /// The readiness index orders reactions differently from the prepared schedule.
    #[error("readiness index does not match the reaction schedule")]
    ReadinessOrder,
    /// An authored state factory returned its original runtime error.
    #[error("state factory failed: {0}")]
    Factory(#[doc = "Original factory diagnostic."] ExecutionError),
    /// A canonical endpoint lacks a matching local adapter or immutable projection.
    #[error("invalid local route binding: {route}")]
    Route {
        /// Endpoint whose binding failed validation.
        route: boomerang_runtime_types::image::RouteIndex,
    },
    /// A borrowed image violates its representation contract.
    #[error("image validation failed: {0}")]
    Image(
        #[doc = "Borrowed structural diagnostic returned by image validation."]
        boomerang_runtime_types::image::ImageValidationError<'a>,
    ),
    /// The required callback slot is absent or has another kind.
    #[error("invalid callback slot {slot}")]
    Binding {
        /// Required callback slot.
        slot: boomerang_runtime_types::image::BindingSlotIndex,
    },
    /// A selected capability belongs to a later slice.
    #[error("unsupported capability: {capability}")]
    Unsupported {
        /// Unsupported contract.
        capability: &'static str,
    },
    /// Concrete storage cannot satisfy the image.
    #[error("insufficient storage: {resource}")]
    Capacity {
        /// Insufficient resource.
        resource: &'static str,
    },
    /// A reaction selects a prohibited policy.
    #[error("prohibited reaction policy: {reaction}")]
    Policy {
        /// Affected reaction.
        reaction: boomerang_runtime_types::image::ReactionIndex,
    },
    /// Physical mapping or timer configuration is invalid.
    #[error("invalid timing configuration")]
    Timing,
}

/// Rejection of a native reservation, publication, or cancellation.
///
/// Publication returns rejected input ownership to its producer and retains the reservation.
/// The producer can correct the input or cancel the reservation; rejection does not silently release its payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum AdmissionError {
    /// No bounded ingress slot is available. The caller can retry.
    #[error("admission capacity exhausted")]
    Capacity,
    /// The identity has another epoch, generation, or state.
    #[error("stale admission identity")]
    StaleIdentity,
    /// The destination does not declare ordinary physical ingress.
    #[error("invalid native destination")]
    Destination,
    /// Capture time or checked tag assignment is invalid.
    #[error("native input timing rejected")]
    Timing,
    /// Authorized lifecycle policy has closed fresh admission.
    #[error("admission closed")]
    Closed,
    /// An identity or publication revision cannot advance.
    #[error("admission generation exhausted")]
    GenerationExhausted,
}
