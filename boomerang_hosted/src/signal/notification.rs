//! Retained worker publication evidence above a bounded wake channel.
//!
//! Each application worker has its own destination.
//! Atomic revisions retain publication evidence across token capture, wake consumption, and registration.
//! The pending flag coalesces repeated publications until the consumer inspects work.
//!
//! The bounded channel retains a wake request across prerequisite inspection and native receipt.
//! A full channel already requests another inspection, so publication never waits for channel capacity.
//! Channel receipt consumes only that request. It leaves logical pending evidence for [`Notification::take`].
//! A request that outlives its consumed publication causes at most one extra prerequisite inspection.
//! The channel library owns sleeper registration; this module has no native parking protocol.
//!
//! Revision exhaustion retains the maximum revision and a pending wake.
//! The caller converts the failed increment into its own failure policy.

use crate::signal::WakeChannel;
use boomerang_runtime::execution::failure::WakeToken;
use std::{
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    time::Instant,
};

/// Portable publication evidence and a channel destination for exactly one notification consumer.
#[derive(Default)]
pub(super) struct Notification {
    /// Monotonic publication revision; wake consumption never resets this value.
    pub(super) revision: AtomicU64,
    /// Unconsumed publication, including publication after revision exhaustion.
    pending: AtomicBool,
    /// Coalesced native wake requests, independent of logical publication consumption.
    wake: WakeChannel,
}

impl Notification {
    /// Captures the publication revision before the consumer inspects its prerequisites.
    pub fn token(&self) -> WakeToken {
        WakeToken::new(self.revision.load(Ordering::Acquire))
    }

    /// Retains publication and requests channel receipt. Returns false on revision exhaustion.
    pub fn publish(&self) -> bool {
        self.pending.store(true, Ordering::Release);
        let advanced = self
            .revision
            .try_update(Ordering::Release, Ordering::Relaxed, |value| {
                value.checked_add(1)
            })
            .is_ok();
        self.wake.publish();
        advanced
    }

    /// Consumes coalesced publication evidence without invalidating older tokens.
    pub fn take(&self) -> bool {
        if !self.pending.load(Ordering::Acquire) {
            return false;
        }
        self.wake.take();
        self.pending.swap(false, Ordering::AcqRel)
    }

    /// Checks publication before the consumer registers or enters native sleep.
    pub fn ready(&self, observed: WakeToken) -> bool {
        self.pending.load(Ordering::Acquire) || self.token() != observed
    }

    /// Receives a wake request unless retained evidence already requests another prerequisite check.
    pub fn wait(&self, observed: WakeToken, deadline: Option<Instant>) {
        if !self.ready(observed) {
            self.wake
                .wait(deadline.map(|deadline| deadline.saturating_duration_since(Instant::now())));
        }
    }
}
