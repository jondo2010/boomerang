//! The same source declaration runs in the build script and the portable target.
use boomerang::prelude::*;
use core::sync::atomic::{AtomicU32, Ordering};

/// Payload observed by the reactor.
pub static RECEIVED: AtomicU32 = AtomicU32::new(0);

/// Local physical action.
#[derive(Default, Resources)]
pub struct Events {
    /// Input from the platform.
    sample: Physical<u32>,
}

/// Simulated hardware holds its interrupt endpoint after startup.
pub static PRODUCER: std::sync::Mutex<Option<PhysicalSender<u32>>> = std::sync::Mutex::new(None);

/// A physical input source.
#[derive(Reactor)]
#[reactor(resources = Events)]
pub struct Device;

#[reactions]
impl Device {
    /// Bind the producer after platform validation.
    #[init]
    fn new(_: (), #[sender(sample)] producer: PhysicalSender<u32>) -> Self {
        *PRODUCER.lock().unwrap() = Some(producer);
        Self
    }

    /// Observe the value after native admission.
    #[reaction]
    fn observe(&self, #[trigger(sample)] value: &u32) {
        RECEIVED.store(*value, Ordering::SeqCst);
    }
}
