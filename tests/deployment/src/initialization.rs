//! A child rejects its parent-supplied configuration after parent startup.
use boomerang::prelude::*;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Configuration factory calls on the target.
pub static FACTORIES: AtomicUsize = AtomicUsize::new(0);
/// Parent states released after the child fails.
pub static DROPS: AtomicUsize = AtomicUsize::new(0);

/// Move-only payload that must survive target verification.
pub struct Settings(u32);

/// Supply a distinct value on each call.
pub fn settings() -> Settings {
    Settings(41 + FACTORIES.fetch_add(1, Ordering::SeqCst) as u32)
}

/// Owner of the child configuration.
pub struct Parent;

/// Parent-owned resources.
#[derive(Resources)]
pub struct Children {
    /// Child that rejects setup.
    child: Child<Dependent>,
}
impl Reactor for Parent {
    type Config = Settings;
    type Interface = ();
    type Resources = Children;
    fn configure(config: &Settings) -> Result<Children, Error> {
        Ok(Children {
            child: Child::new(Settings(config.0 + 1))?,
        })
    }
}
#[reactions]
impl Parent {
    #[init]
    /// Consume the verified configuration.
    fn new(config: Settings) -> Self {
        assert_eq!(config.0, 41);
        Self
    }
    #[reaction(startup)]
    /// Publish only after all constructors succeed.
    fn start(&self, #[write(child.input)] mut input: Out<u32>) -> ReactionResult {
        input.set(42)
    }
}
impl Drop for Parent {
    fn drop(&mut self) {
        DROPS.fetch_add(1, Ordering::SeqCst);
    }
}

/// Child input used by the parent.
#[derive(Interface, Default)]
pub struct Ports {
    /// Receive the startup value.
    input: Input<u32>,
}

/// Reject the exact value derived by the parent.
#[derive(Reactor)]
#[reactor(config = Settings, interface = Ports)]
pub struct Dependent;
#[reactions]
impl Dependent {
    #[init(fallible)]
    /// Consume the verified configuration.
    fn new(config: Settings) -> Result<Self, Error> {
        assert_eq!(config.0, 42);
        Err("child initialization failed")
    }
    #[reaction]
    /// Initialization failure prevents delivery.
    fn receive(&self, #[trigger(input)] _: &u32) {}
}
