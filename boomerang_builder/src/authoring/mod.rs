//! Resolve the resources and methods of a configured reactor.
//!
//! The `boomerang` facade supplies the resource kinds and parameter roles.
//! Implement [`ResourceKind`] and [`ParameterRole`] if you supply a different front end.
//!
//! 1. Visit the public interface and private resources with a [`Collector`].
//! 2. Pass the callback signatures to [`Collector::resolve`] to obtain a [`Plan`].
//! 3. Call [`project`] to obtain the reactor builder and its child handles.
//!
//! # Select an input
//!
//! A read can match either input below. Their payload types differ, but the resolver
//! needs a unique path before it checks the payload. Select `temperature` explicitly.
//!
//! ```
//! use boomerang_builder::authoring::{
//!     Access, Availability, Collector, Parameter, ParameterRole, ResourceKind, Shape, Signature,
//! };
//! use std::any::TypeId;
//!
//! #[derive(Clone, Copy)]
//! struct Input;
//! impl ResourceKind for Input {
//!     fn shape(self) -> Shape { Shape::Input }
//!     fn can_trigger(self, child: bool) -> bool { !child }
//! }
//!
//! #[derive(Clone, Copy)]
//! struct Read;
//! impl ParameterRole for Read {
//!     type Kind = Input;
//!     fn access(self) -> Access { Access::Read }
//!     fn accepts(self, _: Input, child: bool) -> bool { !child }
//! }
//!
//! struct Sensor;
//! let bind = |path: &'static str| {
//!     let mut fields = Collector::default();
//!     for (name, payload) in [
//!         ("temperature", TypeId::of::<i32>()),
//!         ("enabled", TypeId::of::<bool>()),
//!     ] {
//!         fields.enter(name);
//!         fields.leaf(Input, payload);
//!         fields.exit();
//!     }
//!     fields.begin_private();
//!     let sample = Signature {
//!         id: "sample", mutable: false, effect: None, priority: 0,
//!         mode: "", deadline: None, triggers: &[], inferred_trigger: None,
//!         args: vec![Parameter {
//!             role: Read, path, payload: TypeId::of::<i32>(),
//!             bank: false, trigger: true, required: true,
//!         }],
//!     };
//!     let available = Availability { clock: false, bank: false, deadline: false };
//!     fields.resolve(TypeId::of::<Sensor>(), &[sample], available)
//! };
//!
//! assert!(bind("").is_err());
//! let plan = bind("temperature")?;
//! assert_eq!(plan.methods().next().unwrap().triggers(), &["temperature"]);
//! # Ok::<(), String>(())
//! ```

mod collect;
mod lower;
mod model;
mod resolve;
pub use collect::Collector;
pub use lower::{project, ProjectedReactor};
pub use model::*;

mod application;
pub use application::*;

mod bank;
pub(crate) use bank::BankResource;
pub use bank::{Bank, BankProjection};
mod reactor;
pub use reactor::{
    ChildHandle, FieldHandle, InputPort, OutputPort, ReactionBuilder, ReactorBuilder,
};
pub(crate) use reactor::{DeclaredField, DeclaredPort, DefinitionOwner};
