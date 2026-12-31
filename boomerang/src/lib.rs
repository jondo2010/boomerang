#![doc=include_str!("../README.md")]
//!
//! ## Hosted execution
//!
//! Enable the `hosted` feature to run a topology on the host.
//!
//! ```rust
//! use boomerang::prelude::*;
//!
//! #[derive(Default, Reactor)]
//! struct Hello(bool);
//!
//! #[reactions]
//! impl Hello {
//!     #[reaction(startup)]
//!     fn start(&mut self) { self.0 = true; }
//! }
//!
//! let mut app = TopologyBuilder::new("hello").unwrap();
//! app.component::<Hello>("main", ()).unwrap();
//! let run = app.finish().unwrap().run_logical(None).unwrap();
//! assert!(run.state::<Hello>("main").unwrap().0);
//! ```
//!
//! ## Feature flags
#![doc = document_features::document_features!()]
#![deny(unsafe_code, missing_docs)]
#![deny(clippy::all)]
#![deny(clippy::missing_docs_in_private_items)]
#![cfg_attr(not(feature = "builder"), no_std)]

// Use the same absolute macro path inside the facade and in its doctests.
extern crate self as boomerang;

#[cfg(feature = "builder")]
pub mod plan;
pub use boomerang_macros::{
    builder_only, reaction_metadata, reactions, Interface, PortPayload, Reactor, Resources,
};
use core::{
    any::{Any, TypeId},
    marker::PhantomData,
};
#[cfg(feature = "builder")]
pub use plan::InvokeMethod;
mod collections;
pub use collections::*;
mod capabilities;
pub use capabilities::*;
#[cfg(feature = "hosted")]
mod hosted;
#[cfg(feature = "hosted")]
pub use boomerang_hosted::StopHandle;
#[cfg(feature = "output-observation")]
pub use boomerang_hosted::{ObserveError, OutputEvidence, OutputObserver, OutputRequest};
#[cfg(feature = "output-observation")]
pub use boomerang_runtime::time::ProgressBound;
#[cfg(feature = "hosted")]
pub use hosted::{CompiledApplication, CompiledSchedule, RunConfiguration, RunOptions};
#[cfg(feature = "hosted")]
#[doc(hidden)]
pub use hosted::{HostedInitialize, Registration, SenderBindings};
#[cfg(feature = "builder")]
mod metadata;
#[cfg(feature = "builder")]
pub mod topology;
#[cfg(feature = "builder")]
pub use topology::{ConfiguredGraph, TopologyBuilder};

/// Emit builder items when the facade includes the builder.
#[doc(hidden)]
#[cfg(feature = "builder")]
#[macro_export]
macro_rules! __builder_items { ($($items:item)*) => { $($items)* }; }
/// Omit builder items from targets without the builder.
#[doc(hidden)]
#[cfg(not(feature = "builder"))]
#[macro_export]
macro_rules! __builder_items {
    ($($items:item)*) => {};
}

// Expand against facade features, which can differ from the consumer's features.
/// Emit factory registration code when the facade supports live execution.
#[doc(hidden)]
#[cfg(feature = "hosted")]
#[macro_export]
macro_rules! __hosted_items { ($($items:item)*) => { $($items)* }; }
/// Omit live factory registration from other targets.
#[doc(hidden)]
#[cfg(not(feature = "hosted"))]
#[macro_export]
macro_rules! __hosted_items {
    ($($items:item)*) => {};
}

#[cfg(feature = "portable")]
pub mod portable;

/// Imports for generated schedules. Use the configured facade alias.
#[doc(hidden)]
#[cfg(feature = "portable")]
pub mod __generated {
    pub use boomerang_runtime as runtime;
    pub use boomerang_runtime_types::image;
    pub use tinymap::{IndexSpan, SliceRange, TinyMapRef};
}

#[doc(hidden)]
pub mod check;
mod sender;
pub use sender::PhysicalSender;
mod resource;
pub use resource::*;
mod reactor;
pub use reactor::*;

#[cfg(any(feature = "hosted", feature = "portable"))]
mod binding;
mod schema;
pub use schema::*;
mod payload;
pub use payload::*;

#[cfg(feature = "builder")]
pub use boomerang_builder as builder;

/// Types shared by applications and execution adapters.
///
/// [`Tag`] identifies logical time and the microstep in every build.
/// With `hosted`, use `Pacing` and `StorageLimits` to configure a run. Inspect `Run` after termination.
/// With `portable`, the target supplies a `Clock` and identifies each execution with an `ExecutionEpoch`.
pub mod runtime {
    #[cfg(feature = "hosted")]
    pub use crate::hosted::{run, Export, Pacing, Run, StorageLimits};
    pub use crate::PhysicalSender;
    #[cfg(any(feature = "hosted", feature = "telemetry"))]
    pub use boomerang_runtime::telemetry;
    #[cfg(any(feature = "hosted", feature = "portable"))]
    pub use boomerang_runtime::{error::ExecutionError, sched::machine::Terminal};
    #[cfg(feature = "portable")]
    pub use boomerang_runtime::{
        execution::timing::Clock,
        time::{ClockSample, ExecutionEpoch},
    };
    pub use boomerang_runtime_types::time::Tag;
}

#[cfg(feature = "persistence")]
pub use boomerang_replay::{
    PayloadCodec, PersistentCapture, PersistentPayload, RecordingBundle, Scenario,
};

/// Select persistent derive output using facade features.
#[doc(hidden)]
#[macro_export]
#[cfg(feature = "persistence")]
macro_rules! __persistent_items { ($($items:item)*) => { $($items)* }; }

/// Keep semantic keys available without the codec.
#[doc(hidden)]
#[macro_export]
#[cfg(not(feature = "persistence"))]
macro_rules! __persistent_items {
    ($($items:item)*) => {};
}

/// Common declarations and reaction capabilities.
///
/// Import `boomerang::prelude::*` in a module that declares reactors.
/// The `builder` feature adds topology construction. The `hosted` feature adds live compilation and run options.
/// Use [`crate::runtime`] for platform types and execution status.
pub mod prelude {
    pub use crate::runtime::PhysicalSender;
    #[cfg(feature = "builder")]
    pub use crate::topology::{
        broadcast, connect, Connection, FlattenPorts, ReactorChildren, ReactorPorts,
    };
    #[cfg(feature = "persistence")]
    pub use crate::PersistentPayload;
    pub use crate::{
        builder_only, reactions, BankInfo, Child, Deadline, DeadlineInfo, DirectOutcome,
        EffectContract, Error, Initialize, Input, Inputs, Interface, InvocationResult, Logical,
        Mode, Modes, Once, Out, Output, OutputOutcome, Outputs, Physical, PhysicalClock,
        PortPayload, Presence, ReactionResult, Reactor, Resources, Schedule, SchemaKey, Stop, Tag,
        Timer, Transition,
    };
    #[cfg(feature = "builder")]
    pub use crate::{config_factory, Bank, ConfiguredGraph, TopologyBuilder};
    #[cfg(feature = "hosted")]
    pub use crate::{
        CompiledApplication, CompiledSchedule, RunConfiguration, RunOptions, StopHandle,
    };
}

#[cfg(feature = "replay")]
pub use boomerang_replay::{
    Capture, Comparison, Interval, Intervals, RecordedEvent, Recording, Stream,
};

/// Hosted recording storage.
#[cfg(feature = "mcap")]
pub mod replay {
    pub use boomerang_mcap::Mcap;
}
#[cfg(feature = "hosted")]
mod deferred;
#[cfg(feature = "hosted")]
pub use deferred::*;
