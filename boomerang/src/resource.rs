//! Resource declarations and structural traversal.
//!
//! A declaration separates public ports from private resources.
//! Both implement [`Resource`] so a [`Visitor`] can inspect the same paths during compilation and target verification.
//! A leaf identifies one port, timer, action, deadline or mode group.

use super::*;
use core::time::Duration;
/// Resource category and declaration parameters reported during traversal.
/// All offsets, periods and delays use nanoseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A port that receives values from outside the reactor.
    Input,
    /// A port that publishes values from the reactor.
    Output,
    /// A timer with an initial offset and a fixed interval.
    Timer {
        /// Time from startup to the first tick in nanoseconds.
        offset: u64,
        /// Interval between successive ticks in nanoseconds.
        period: u64,
    },
    /// A timer that fires once at the specified offset.
    Once(u64),
    /// A logical action with the specified minimum delay.
    Logical(u64),
    /// A physical action with the specified minimum delay.
    Physical(u64),
    /// A reaction start deadline relative to its release time.
    Deadline(u64),
    /// A group of modes identified by its initial mode name.
    Modes(&'static str),
}
/// A single resource with its kind and local payload type.
#[derive(Clone, Copy, Debug)]
#[cfg_attr(not(feature = "builder"), allow(dead_code))]
pub struct Leaf {
    /// Resource category and any timing or mode parameters.
    pub(crate) kind: Kind,
    /// Local type identity for payload or mode checks.
    pub(crate) payload: TypeId,
}
/// A field selector carries local Rust identity until the visitor checks the mode group.
#[derive(Clone, Copy)]
pub struct ModeScope {
    /// Rust type identity of the mode group.
    pub group: TypeId,
    /// Stable name of the selected mode within that group.
    pub name: &'static str,
}

impl ModeScope {
    /// Record the group type and name of a mode selector.
    pub fn new<M: Mode>(mode: M) -> Self {
        Self {
            group: TypeId::of::<M>(),
            name: mode.name(),
        }
    }
}

/// Traverse a configured resource tree in declaration order.
/// A visitor can track the current path by pairing each entry with its corresponding exit.
pub trait Visitor {
    /// Enter member `i` of an indexed collection with the given width.
    fn index(&mut self, i: usize, width: usize);
    /// Leave the current collection member.
    fn end_index(&mut self);
    /// Enter a child reactor with the selected implementation type.
    fn child(&mut self, implementation: TypeId);
    /// Collect a configured child for compilation or runtime-compiled execution.
    #[cfg(feature = "builder")]
    fn configured_child(
        &mut self,
        implementation: TypeId,
        #[cfg(feature = "hosted")] _registration: Option<Registration>,
        _metadata: metadata::ChildMetadata,
        _take: &mut dyn FnMut() -> Option<Box<dyn Any>>,
    ) {
        self.child(implementation);
    }
    /// Allow target verification to move a child configuration into its typed slot.
    fn child_config(&mut self, _config: &dyn Any) {}
    /// Leave the child and restore the parent's resource scope.
    fn end_child(&mut self);
    /// Enter the selected mode scope, or leave it when the argument is `None`.
    fn mode(&mut self, mode: Option<ModeScope>);
    /// Append a named field to the current resource path.
    fn enter(&mut self, name: &str);
    /// Return to the enclosing resource path.
    fn exit(&mut self);
    /// Visit a terminal declaration at the current path.
    fn leaf(&mut self, leaf: Leaf);
}
/// Describe a port, resource or group of resources for structural traversal.
pub trait Resource {
    #[cfg(feature = "builder")]
    /// Stable identity for deployments that substitute implementations.
    #[doc(hidden)]
    fn interface_contract() -> Option<(&'static str, u64)>
    where
        Self: Sized,
    {
        None
    }
    /// Only derived interfaces opt into typed parent projection.
    #[doc(hidden)]
    #[cfg(feature = "builder")]
    fn wiring<R: Reactor<Interface = Self>>() -> Option<topology::Wiring>
    where
        Self: Sized,
    {
        None
    }

    /// Finish selecting the callback when both projections are available.
    #[doc(hidden)]
    #[cfg(feature = "builder")]
    fn child_wiring<R: Reactor<Resources = Self>>() -> Option<topology::Wiring>
    where
        Self: Sized,
        R::Interface: topology::ParentField,
    {
        None
    }

    /// Project a typed codec factory from an interface without constructing the payload.
    #[cfg(feature = "persistence")]
    #[doc(hidden)]
    fn capability(_: TypeId) -> Option<PortCapability>
    where
        Self: Sized,
    {
        None
    }
    /// Return the stable schema key for a payload type known to this resource.
    /// Resources without payloads use the default implementation.
    fn payload_key(_: TypeId) -> Option<&'static str>
    where
        Self: Sized,
    {
        None
    }
    /// Report the resource and its nested declarations to `v`.
    fn visit(&self, v: &mut dyn Visitor);
}
impl Resource for () {
    #[cfg(feature = "builder")]
    fn wiring<R: Reactor<Interface = Self>>() -> Option<topology::Wiring> {
        R::Resources::child_wiring::<R>()
    }
    fn visit(&self, _: &mut dyn Visitor) {}
}
/// Declares typed ports with schema lookup and resource traversal.
macro_rules! port {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        pub struct $name<T>(PhantomData<T>);
        impl<T> Default for $name<T> {
            fn default() -> Self {
                Self(PhantomData)
            }
        }
        impl<T: PortPayload> Resource for $name<T> {
            #[cfg(feature = "persistence")]
            fn capability(id: TypeId) -> Option<PortCapability> {
                (id == TypeId::of::<T>()).then(PortCapability::of::<T>)
            }
            fn payload_key(id: TypeId) -> Option<&'static str> {
                schema::key::<T>(id)
            }
            fn visit(&self, v: &mut dyn Visitor) {
                v.leaf(Leaf {
                    kind: Kind::$name,
                    payload: TypeId::of::<T>(),
                });
            }
        }
    };
}
port!(
    Input,
    "Declare a port that receives values of type `T` from a connected source."
);
port!(
    Output,
    "Declare a port that publishes values of type `T` to connected destinations."
);
/// Periodic timer with nanosecond resolution.
pub struct Timer {
    /// Delay in nanoseconds before the first tick.
    offset: u64,
    /// Interval in nanoseconds between ticks.
    period: u64,
}
impl Timer {
    /// Fire at startup and repeat at the specified interval.
    ///
    /// # Panics
    /// Panics if the period exceeds `u64::MAX` nanoseconds.
    pub const fn every(period: Duration) -> Self {
        Self::after_every(Duration::ZERO, period)
    }

    /// Fire after the initial offset and repeat at the specified interval.
    ///
    /// # Panics
    /// Panics if either duration exceeds `u64::MAX` nanoseconds.
    pub const fn after_every(offset: Duration, period: Duration) -> Self {
        Self::with_offset(Self::nanos(offset), Self::nanos(period))
    }

    /// Convert without truncating durations outside the timer range.
    const fn nanos(duration: Duration) -> u64 {
        let nanos = duration.as_nanos();
        assert!(
            nanos <= u64::MAX as u128,
            "timer duration exceeds u64 nanoseconds"
        );
        nanos as u64
    }

    /// Set the first tick at offset zero and repeat every `period` nanoseconds.
    pub const fn periodic(period: u64) -> Self {
        Self::with_offset(0, period)
    }
    /// Set the first tick at `offset` nanoseconds and repeat every `period` nanoseconds.
    pub const fn with_offset(offset: u64, period: u64) -> Self {
        Self { offset, period }
    }
}
/// Whether a named timer fired at the current logical tag.
#[derive(Debug, Copy, Clone)]
pub struct Presence(pub bool);
impl<'a> Param<'a> for Presence {
    type Access = check::Presence;
    type Value = ();
    fn arg(path: &'static str, trigger: bool) -> Arg {
        Arg {
            role: Role::Presence,
            ..Out::<()>::arg(path, trigger)
        }
    }
    fn get(frame: &'a Frame<'a>, i: ArgumentIndex) -> Result<Self, Error> {
        frame.slots[i]
            .value
            .and_then(|v| v.downcast_ref::<bool>())
            .copied()
            .map(Self)
            .ok_or("timer presence unavailable")
    }
}

impl Resource for Timer {
    fn visit(&self, v: &mut dyn Visitor) {
        v.leaf(Leaf {
            kind: Kind::Timer {
                offset: self.offset,
                period: self.period,
            },
            payload: TypeId::of::<()>(),
        });
    }
}
