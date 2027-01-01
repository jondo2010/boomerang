//! Hosted diagnostics for the same replay attempt across selection, compilation and execution.
use crate::{builder::compiler::PortId, Tag};
use boomerang_runtime_types::image::PortIndex;
use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicUsize, Ordering},
};
use tracing::{debug, debug_span, enabled, trace, Level, Span};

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

/// Keep occurrence numbers only for accepted boundary deliveries. Several endpoints can share a slot.
#[derive(Default)]
pub(super) struct Deliveries(BTreeMap<PortIndex, Vec<(PortId, usize)>>);

impl Deliveries {
    /// Avoid allocation and identity copies when the subscriber only needs decisions.
    pub(super) fn bind<'a>(
        ports: &BTreeMap<PortId, PortIndex>,
        deliveries: impl Iterator<Item = &'a PortId>,
    ) -> Self {
        let mut result = Self::default();
        if enabled!(target: TARGET, Level::TRACE) {
            for id in deliveries {
                if let Some(&slot) = ports.get(id) {
                    result.0.entry(slot).or_default().push((id.clone(), 0));
                }
            }
        }
        result
    }

    /// Count only transfers that reached the scheduler acceptance boundary.
    pub(super) fn accepted(&mut self, slot: PortIndex, tag: Tag) {
        if let Some(streams) = self.0.get_mut(&slot) {
            for (delivery, count) in streams {
                *count += 1;
                trace!(target: TARGET, delivery = %delivery, %tag, occurrence = *count, "Accepted recorded delivery");
            }
        }
    }
}
