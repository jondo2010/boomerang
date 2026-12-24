#![doc = include_str!("../README.md")]
//!
//! ## Validate one reactor
//!
//! Application developers normally use the `boomerang` facade. A compiler integration
//! can build a [`compiler::ReactorDeclaration`] directly or use [`authoring::project`].
//! Both paths produce the same input for validation.
//!
//! This example declares a periodic timer and a reaction that it activates.
//! The timer first fires after 10 milliseconds. It then fires every 20 milliseconds.
//! Resolution checks the timer and its relationship to the reaction without executing any callback.
//!
//! ```
//! use boomerang_builder::compiler::{
//!     ReactionDeclaration, ReactionTrigger, ReactorDeclaration, ReactorField,
//! };
//!
//! let sensor = ReactorDeclaration {
//!     contract: "example.sensor".into(),
//!     implementation: "Sensor".into(),
//!     fields: vec![ReactorField::Periodic("tick".into(), 10_000_000, 20_000_000)],
//!     reactions: vec![ReactionDeclaration {
//!         name: "sample".into(),
//!         triggers: vec![ReactionTrigger::Field("tick".into())],
//!         arguments: vec![],
//!         mutable: true,
//!         priority: 0,
//!         mode: None,
//!         deadline: None,
//!         external_effect: false,
//!     }],
//! };
//!
//! let component = sensor.resolve()?;
//! let descriptor = component.descriptor();
//! assert_eq!(descriptor.reaction_slots()[0].id.to_string(), "Sensor/sample");
//! # Ok::<(), boomerang_builder::compiler::DeclarationError>(())
//! ```
//!
//! [`compiler::ReactorDeclaration::resolve`] leaves storage bounds unknown.
//! Use [`compiler::ReactorDeclaration::resolve_with_bounds`] to supply [`DescriptorBounds`]
//! for a deployment with fixed memory limits.
//!
//! ## Feature flags
#![doc = document_features::document_features!()]
#![deny(unsafe_code)]
#![deny(missing_docs)]
#![deny(clippy::all)]
#![deny(clippy::missing_docs_in_private_items)]

pub mod authoring;
pub mod compiler;
mod descriptor;
pub use boomerang_runtime_types::image::TransitionKind;
pub use compiler::{ModeTransitionKind, PortDirection};
pub use descriptor::*;
