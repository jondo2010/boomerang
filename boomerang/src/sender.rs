//! Typed handoff from a physical producer to the selected target transport.

/// A producer for one physical action in one execution.
///
/// Request this handle after the configuration argument with `#[sender(action)]`.
/// Request each action once. Clone the handle for additional producers.
/// A platform must reject stale epochs.
pub struct PhysicalSender<T>(Endpoint<T>);

/// Generated adapters need only an epoch and a function pointer.
enum Endpoint<T> {
    /// A nonblocking platform transport selected for this action.
    Platform(u64, fn(u64, T) -> Result<(), T>),
    /// The live owner accepts requests through a rendezvous.
    #[cfg(feature = "hosted")]
    Live(boomerang_hosted::LocalSender<crate::hosted::HostedValue>),
}

impl<T> Clone for PhysicalSender<T> {
    fn clone(&self) -> Self {
        Self(match &self.0 {
            Endpoint::Platform(epoch, submit) => Endpoint::Platform(*epoch, *submit),
            #[cfg(feature = "hosted")]
            Endpoint::Live(sender) => Endpoint::Live(sender.clone()),
        })
    }
}

impl<T: Send + Sync + 'static> PhysicalSender<T> {
    /// Return the payload identity for build-time action checks.
    #[doc(hidden)]
    pub const fn payload_type() -> core::any::TypeId {
        core::any::TypeId::of::<T>()
    }

    /// Bind the generated platform function after execution identity validation.
    #[doc(hidden)]
    pub fn from_platform(epoch: u64, submit: fn(u64, T) -> Result<(), T>) -> Self {
        Self(Endpoint::Platform(epoch, submit))
    }

    /// Attempt an immediate handoff. Rejection returns the original value.
    ///
    /// Success transfers ownership to the transport. Scheduler admission happens separately.
    /// The live transport requires a waiting receiver. A generated target selects its own
    /// bounded transport and determines whether this operation is interrupt-safe.
    pub fn try_send(&self, value: T) -> Result<(), T> {
        match &self.0 {
            Endpoint::Platform(epoch, submit) => submit(*epoch, value),
            #[cfg(feature = "hosted")]
            Endpoint::Live(sender) => sender
                .try_send(crate::hosted::HostedValue(Box::new(value)))
                .map_err(|v| *v.0.downcast::<T>().expect("producer type")),
        }
    }

    /// Bind one live producer to the local scheduler inbox.
    #[cfg(feature = "hosted")]
    pub(crate) fn live(sender: boomerang_hosted::LocalSender<crate::hosted::HostedValue>) -> Self {
        Self(Endpoint::Live(sender))
    }

    /// Wait for scheduler acceptance on a separate live producer thread.
    /// A closed or full destination returns the original value.
    /// A generated endpoint only supports `try_send` and rejects blocking submissions.
    #[cfg(feature = "hosted")]
    pub fn send(&self, value: T) -> Result<(), T> {
        match &self.0 {
            Endpoint::Platform(..) => Err(value),
            Endpoint::Live(sender) => sender
                .send(crate::hosted::HostedValue(Box::new(value)))
                .map_err(|v| *v.0.downcast::<T>().expect("producer type")),
        }
    }
}
