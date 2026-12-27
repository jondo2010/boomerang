//! Public deployment contracts across real native workers and caller-owned coordination.
//!
//! Shared fixtures supply authored barriers, clocks, bindings, and compiler-independent images.
//! Private lock-exclusion and coordinator interleaving tests remain beside the control protocol.

use crate::test_support::images;
use crate::test_support::{clock, launch, options};
use crate::test_support::{Body, Definition};
use crate::{
    DeploymentRunner, ExecutionOptions, FailureCause, NativeClock, SupervisorClock, TerminalStatus,
    WorkerLauncher, WorkerPhase,
};
use boomerang_runtime::{
    error::ExecutionError,
    execution::invocation::CallbackOutcome,
    sched::{
        effects::{DirectOutcome, OutputOutcome},
        lifecycle::StopRequest,
        machine::Terminal,
    },
    time::ExecutionEpoch,
};
use boomerang_runtime_types::image::*;
use std::{
    cell::Cell,
    rc::Rc,
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc, Arc, Barrier,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

mod failure;
mod input;
mod routes;
mod startup;
mod stop;
