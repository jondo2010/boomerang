//! Bounded channel transport for worker and coordinator wake requests.
//!
//! Deployment setup creates one channel for each worker and the deployment coordinator.
//! Concurrent publishers request a prerequisite inspection through [`WakeChannel::publish`].
//! Exactly one consumer removes requests through [`WakeChannel::take`] or [`WakeChannel::wait`].
//! One queued request is sufficient: the consumer rechecks all of its prerequisites after receipt.
//! A full channel therefore coalesces requests instead of delaying publishers.
//!
//! The channel owns sleeper registration and native wakeup synchronization.
//! This adapter adds no parking mutex, condition variable, or sleep-registration handshake.
//! The channel library still uses internal synchronization when it registers or wakes a sleeper.
//! Its bounded buffer allocates during construction; active sends and receives reuse that buffer.
//!
//! Receipt consumes a transport request, not an admission obligation or a deployment command.
//! Worker signals retain their own wake revisions and logical pending evidence.
//! The deployment coordinator inspects its deadline roster after receipt.

use crossbeam_channel::{bounded, Receiver, Sender, TrySendError};
use std::time::Duration;

/// One coalescing wake destination with concurrent publishers and exactly one consumer.
pub(crate) struct WakeChannel {
    /// Requests another prerequisite inspection without waiting for transport capacity.
    sender: Sender<()>,
    /// Sole consumer endpoint, retained alongside the sender for the destination's entire lifetime.
    receiver: Receiver<()>,
}

impl Default for WakeChannel {
    fn default() -> Self {
        let (sender, receiver) = bounded(1);
        Self { sender, receiver }
    }
}

impl WakeChannel {
    /// Queues one wake request or coalesces it with an already queued request.
    pub fn publish(&self) {
        match self.sender.try_send(()) {
            Ok(()) | Err(TrySendError::Full(())) => {}
            Err(TrySendError::Disconnected(())) => {
                unreachable!("wake destination retains its receiver")
            }
        }
    }

    /// Removes one queued request without waiting.
    pub fn take(&self) -> bool {
        self.receiver.try_recv().is_ok()
    }

    /// Receives one request or returns when the native `timeout` expires.
    /// `None` waits without a timeout. Both endpoints remain alive throughout this operation.
    pub fn wait(&self, timeout: Option<Duration>) {
        if let Some(timeout) = timeout {
            let _ = self.receiver.recv_timeout(timeout);
        } else {
            self.receiver
                .recv()
                .expect("wake destination retains its sender");
        }
    }
}
