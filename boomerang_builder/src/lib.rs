#![doc = include_str!("../README.md")]
//!
//! ## Validate one reactor
//!
//! The facade uses [`authoring::project`] to populate a [`authoring::ReactorBuilder`] from a resolved plan.
//! Manual callers can use the same builder. Use [`compiler::ReactorDeclaration`] for explicit imports.
//!
//! This example declares a periodic timer and a reaction that it activates.
//! The timer first fires after 10 milliseconds. It then fires every 20 milliseconds.
//! Resolution checks the timer and its relationship to the reaction without executing any callback.
//!
//! ```
//! use boomerang_builder::{
//!     authoring::ReactorBuilder,
//!     compiler::{ReactionDeclaration, ReactionTrigger, ReactorField},
//!     DescriptorBounds,
//! };
//!
//! let mut sensor = ReactorBuilder::new("example.sensor", "Sensor")?;
//! let tick = sensor.field(ReactorField::Periodic("tick".into(), 10_000_000, 20_000_000))?;
//! sensor.add_reaction(ReactionDeclaration {
//!     name: "sample".into(),
//!     triggers: vec![ReactionTrigger::Field(tick)],
//!     arguments: vec![],
//!     mutable: true,
//!     priority: 0,
//!     mode: None,
//!     deadline: None,
//!     external_effect: None,
//! })?;
//!
//! let component = sensor.resolve_with_bounds(DescriptorBounds::default())?;
//! let descriptor = component.descriptor();
//! assert_eq!(descriptor.reaction_slots()[0].id.to_string(), "Sensor/sample");
//! # Ok::<(), boomerang_builder::compiler::DeclarationError>(())
//! ```
//!
//! The default bounds leave storage requirements unknown.
//! Supply explicit [`DescriptorBounds`] for a deployment with fixed memory limits.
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
