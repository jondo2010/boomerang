//! Hosted diagnostics for the same replay attempt across selection, compilation and execution.
use std::sync::atomic::{AtomicUsize, Ordering};
use tracing::{debug, debug_span, Span};

/// Filter shared with the recording and comparison events.
const TARGET: &str = "boomerang::replay";

/// Assign a process-local correlation number only when the subscriber accepts this span.
pub(super) fn attempt() -> Span {
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    debug_span!(target: TARGET, "replay", attempt = NEXT.fetch_add(1, Ordering::Relaxed))
}

/// Report the outer preflight reason without dumping the error chain or compiler state.
pub(crate) fn reject(error: &anyhow::Error) {
    debug!(target: TARGET, reason = %error, "Preflight rejected before initialization");
}

/// Distinguish explicit choices even when the caller selects the default value.
pub(super) fn origin(default: bool) -> &'static str {
    if default {
        "default"
    } else {
        "explicit"
    }
}
