#![doc=include_str!("../README.md")]
//!
//! With `builder`, use [ApplicationBuilder::new] for reusable root declarations.
//! Resolve each selection with [Deployment::resolve_with_bounds] in a build script.
//! The `hosted` feature adds runtime compilation. Recording and replay require hosted compilation.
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
//! let mut app = ApplicationBuilder::immediate("hello").unwrap();
//! app.component::<Hello>("main", ()).unwrap();
//! let run = app.finish().unwrap().run_logical(None).unwrap();
//! assert!(run.state::<Hello>("main").unwrap().0);
//! ```
//!
//! ## Isolated replay
//!
//! Enable `persistence` to record a controller and its feedback. Select whole roots
//! from one selectable application. Use the same boundary for capture and isolation.
//! This example assumes an application with a controller and a typed status stream.
//!
//! ```ignore
//! use boomerang::{CaptureBoundary, Recording, Replay};
//!
//! let boundary = app.topology().boundary([app.controller.id()])?;
//! let capture = Recording::persistent()
//!     .capture_boundary(&boundary)?
//!     .capture(&app.streams.status)
//!     .finish();
//! let reference = app.deployment(config)?.record(capture).compile()?
//!     .run_logical(None)?.into_recording()?;
//!
//! let replay = Replay::from(&reference)
//!     .boundary(&boundary)
//!     .compare(&app.streams.status);
//! let run = app.deployment(config)?.replay(replay)?.compile()?.run_logical(None)?;
//! let report = run.replay_report().unwrap();
//! ```
//!
//! The reference supplies incoming deliveries at their original tags. By default,
//! replay stops at the first feedback difference. Additional comparisons report
//! differences without stopping. Omit `.compare(...)` to check only feedback.
//! Select `.feedback(FeedbackPolicy::Validated)` to continue with affected inputs
//! marked unverified. Open-loop replay skips feedback checks.
//!
//! A deliberate stop returns a run. Check the replay report separately from
//! scheduler termination. On callback failure, `error.downcast_ref::<ReplayReport>()`
//! gives the partial report. Preserve the error chain for the application cause.
//! Use `replay_from()` for plain input substitution.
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
pub use boomerang_hosted::{ExecutionClock, StopHandle};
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
use topology::TopologyBuilder;
#[cfg(feature = "builder")]
pub use topology::{ConfiguredTopology, Immediate};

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
/// Emit factory registration code when the facade supports runtime compilation.
#[doc(hidden)]
#[cfg(feature = "hosted")]
#[macro_export]
macro_rules! __hosted_items { ($($items:item)*) => { $($items)* }; }
/// Omit hosted factory registration from other targets.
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

#[cfg(feature = "replay")]
pub use boomerang_hosted::DeliveryReport;
#[cfg(feature = "persistence")]
pub use boomerang_replay::streaming::{Overload, RecordingReport};
#[cfg(feature = "persistence")]
pub use boomerang_replay::{
    PayloadCodec, PersistentCapture, PersistentPayload, Projection, RecordingBundle, Scenario,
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
/// The `builder` feature adds topology construction. The `hosted` feature adds runtime compilation and run options.
/// Use [`crate::runtime`] for platform types and execution status.
pub mod prelude {
    pub use crate::runtime::PhysicalSender;
    #[cfg(feature = "builder")]
    pub use crate::topology::{
        broadcast, connect, Connection, FlattenPorts, ReactorChildren, ReactorPorts,
    };
    pub use crate::{
        builder_only, reactions, BankInfo, Child, Deadline, DeadlineInfo, DirectOutcome,
        EffectContract, Error, Initialize, Input, Inputs, Interface, InvocationResult, Logical,
        Mode, Modes, Once, Out, Output, OutputOutcome, Outputs, Physical, PhysicalClock,
        PortPayload, Presence, ReactionResult, Reactor, Resources, Schedule, SchemaKey, Stop, Tag,
        Timer, Transition,
    };
    #[cfg(feature = "builder")]
    pub use crate::{config_factory, ApplicationBuilder, Bank, ConfiguredTopology, Immediate};
    #[cfg(feature = "persistence")]
    pub use crate::{CaptureBoundary, PersistentPayload};
    #[cfg(feature = "hosted")]
    pub use crate::{
        CompiledApplication, CompiledSchedule, ExecutionClock, RunConfiguration, RunOptions,
        StopHandle,
    };
}

#[cfg(feature = "replay")]
pub use boomerang_replay::{
    Capture, Comparison, Difference, FeedbackPolicy, Interval, Intervals, Invalidation,
    OnDifference, RecordedEvent, Recording, ReplayReport, ReplayStop, Stream, Validity,
};

/// Hosted recording storage.
#[cfg(feature = "mcap")]
pub mod replay {
    pub use boomerang_mcap::{Compression, Mcap, McapDestination, Reader, StreamingRecording};
}
#[cfg(feature = "builder")]
mod deployment;
#[cfg(feature = "builder")]
pub use deployment::*;
