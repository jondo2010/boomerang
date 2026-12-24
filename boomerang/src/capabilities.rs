//! Defines action, timing, mode and execution context parameters.
//!
//! A reactor declares an action as [`Logical`] or [`Physical`]. Its reaction receives [`Schedule`] to request delivery.
//! The declared minimum delay and the additional delay both use nanoseconds.
//! [`Stop`] and [`Transition`] each authorize one request because the request consumes the capability.

use super::*;
/// Outcome of a direct external operation performed by a reaction.
/// Report the actual outcome even if the reaction cannot submit its remaining commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirectOutcome {
    /// The operation reached its declared commitment point.
    Committed,
    /// The operation left the external state unchanged.
    Unchanged,
    /// The operation failed before it made a commitment.
    Failed,
    /// The operation can have changed external state, but the result is uncertain.
    Unknown,
}
/// Convert the return value of an effectful reaction into a device outcome.
pub trait EffectReturn {
    /// Report what happened to the external operation.
    fn effect(self) -> DirectOutcome;
}
impl EffectReturn for DirectOutcome {
    fn effect(self) -> DirectOutcome {
        self
    }
}

/// An action that carries `T`. The first field sets the minimum delay in nanoseconds.
/// Use [`Logical`] or [`Physical`] to select the time domain.
pub struct Action<T, const PHYSICAL: bool>(pub u64, PhantomData<T>);
/// An action that uses logical time to determine its delivery tag.
pub type Logical<T> = Action<T, false>;
/// An action that accepts input with a physical capture time.
pub type Physical<T> = Action<T, true>;
impl<T, const P: bool> Action<T, P> {
    /// Declare a minimum delay in nanoseconds. A scheduling request can add a further delay.
    pub fn new(delay: u64) -> Self {
        Self(delay, PhantomData)
    }
}
impl<T, const P: bool> Default for Action<T, P> {
    fn default() -> Self {
        Self::new(0)
    }
}
impl<T: PortPayload, const P: bool> Resource for Action<T, P> {
    fn payload_key(id: TypeId) -> Option<&'static str> {
        schema::key::<T>(id)
    }
    fn visit(&self, v: &mut dyn Visitor) {
        v.leaf(Leaf {
            kind: if P {
                Kind::Physical(self.0)
            } else {
                Kind::Logical(self.0)
            },
            payload: TypeId::of::<T>(),
        })
    }
}
/// Start deadline in nanoseconds relative to the reaction's logical release time.
pub struct Deadline(pub u64);
/// Timer that fires once after the specified offset in nanoseconds.
pub struct Once(pub u64);
/// Exposes each timing declaration as a resource without a payload.
macro_rules! timing {
    ($t:ident) => {
        impl Resource for $t {
            fn visit(&self, v: &mut dyn Visitor) {
                v.leaf(Leaf {
                    kind: Kind::$t(self.0),
                    payload: TypeId::of::<()>(),
                })
            }
        }
    };
}
timing!(Deadline);
timing!(Once);
/// Define the names and initial selection of a mode group.
/// The default value identifies the initial mode.
pub trait Mode: Default + 'static {
    /// Return the stable name that identifies this mode in the declaration.
    fn name(self) -> &'static str;
}
/// Declare a group of mutually exclusive modes with the initial mode `M::default()`.
#[derive(Default)]
pub struct Modes<M>(PhantomData<M>);
impl<M: Mode> Resource for Modes<M> {
    fn visit(&self, v: &mut dyn Visitor) {
        v.leaf(Leaf {
            kind: Kind::Modes(M::default().name()),
            payload: TypeId::of::<M>(),
        })
    }
}

impl<'a, T: 'static> Param<'a> for Option<&'a T> {
    type Access = check::Read;
    type Value = T;
    fn arg(path: &'static str, trigger: bool) -> Arg {
        Arg {
            required: false,
            ..<&T>::arg(path, trigger)
        }
    }
    fn get(f: &'a Frame<'a>, i: usize) -> Result<Self, Error> {
        f.slots[i]
            .value
            .map(|v| v.downcast_ref().ok_or("wrong payload"))
            .transpose()
    }
}
/// A failed scheduling request that returns ownership of its payload.
#[derive(Debug)]
pub struct Rejected<T> {
    /// Cause of the rejection.
    pub reason: Error,
    /// Original value supplied to the scheduling request.
    pub value: T,
}
impl<T> From<Rejected<T>> for Error {
    fn from(e: Rejected<T>) -> Self {
        e.reason
    }
}
/// Permission to schedule values of type `T` on one action during this invocation.
pub struct Schedule<'a, T>(&'a Frame<'a>, usize, PhantomData<T>);
impl<'a, T: 'static> Param<'a> for Schedule<'a, T> {
    type Access = check::Schedule;
    type Value = T;
    fn arg(path: &'static str, trigger: bool) -> Arg {
        Arg {
            role: Role::Schedule,
            ..Out::<T>::arg(path, trigger)
        }
    }
    fn get(f: &'a Frame<'a>, i: usize) -> Result<Self, Error> {
        Ok(Self(f, i, PhantomData))
    }
}
impl<T: crate::payload::Transfer> Schedule<'_, T> {
    /// Request delivery with an additional delay in nanoseconds.
    /// On rejection, the caller recovers the value through [`Rejected::value`].
    /// The frame retains the command error even if the reaction handles the rejection.
    pub fn after(&mut self, delay: u64, value: T) -> Result<(), Rejected<T>> {
        let mut slot = Some(value);
        self.0
            .retain(
                self.0
                    .sink
                    .schedule(self.0.slots[self.1].path, delay, &mut slot),
            )
            .map_err(|reason| Rejected {
                reason,
                value: slot.expect("sink took rejected value"),
            })
    }
    /// Schedule with zero additional delay. The action's minimum delay still applies.
    /// A zero-delay logical action advances to a later microstep.
    pub fn now(&mut self, value: T) -> Result<(), Rejected<T>> {
        self.after(0, value)
    }
}
/// Permission to request graceful shutdown from the current reaction.
pub struct Stop<'a>(&'a Frame<'a>);
/// Permission to enter one declared mode with reset or history semantics.
pub struct Transition<'a>(&'a Frame<'a>, usize);
impl Stop<'_> {
    /// Request graceful shutdown with no additional delay.
    pub fn request(self) -> ReactionResult {
        self.request_after(0)
    }

    /// Add a delay in nanoseconds to the scheduler's graceful shutdown floor.
    pub fn request_after(self, delay: u64) -> ReactionResult {
        self.0
            .retain(self.0.sink.command(Role::Stop, "", delay, &mut ()))
    }
}
impl Transition<'_> {
    /// Request the transition selected by the parameter's binding.
    pub fn request(self) -> ReactionResult {
        let s = &self.0.slots[self.1];
        self.0
            .retain(self.0.sink.command(s.role, s.path, 0, &mut ()))
    }
}
pub use boomerang_runtime_types::time::Tag;
/// Physical clock sample supplied to a reaction by its execution adapter.
#[derive(Clone, Copy, Default)]
pub struct PhysicalClock(pub u64);
/// Index of the current reactor within its bank.
#[derive(Clone, Copy, Default)]
pub struct BankInfo(pub usize);
/// Deadline information supplied by the execution adapter for this invocation.
#[derive(Clone, Copy, Default)]
pub struct DeadlineInfo(pub u64);
/// Logical tag and optional context values available to a reaction.
/// Plan validation checks which optional values the adapter can supply.
#[derive(Clone, Copy, Default)]
pub struct Info {
    /// Logical time and microstep of the invocation.
    pub tag: Tag,
    /// Physical time sample, if the adapter supplies one.
    pub clock: Option<PhysicalClock>,
    /// Current bank member, if the reaction executes in a bank.
    pub bank: Option<BankInfo>,
    /// Deadline value, if the adapter supplies one.
    pub deadline: Option<DeadlineInfo>,
}
/// Maps a callback parameter to its access rules and frame lookup.
macro_rules! capability {
    ($ty:ty,$access:ident,$role:ident,$f:ident,$i:ident,$get:expr) => {
        impl<'a> Param<'a> for $ty {
            type Access = check::$access;
            type Value = ();
            fn arg(path: &'static str, trigger: bool) -> Arg {
                Arg {
                    role: Role::$role,
                    ..Out::<()>::arg(path, trigger)
                }
            }
            fn get($f: &'a Frame<'a>, $i: usize) -> Result<Self, Error> {
                $get
            }
        }
    };
}
capability!(Stop<'a>, Context, Stop, f, _i, Ok(Stop(f)));
capability!(
    Transition<'a>,
    Transition,
    Transition,
    f,
    i,
    Ok(Transition(f, i))
);
capability!(Tag, Context, Tag, f, _i, Ok(f.info.tag));
capability!(
    PhysicalClock,
    Context,
    Clock,
    f,
    _i,
    f.info.clock.ok_or("clock unavailable")
);
capability!(
    BankInfo,
    Context,
    Bank,
    f,
    _i,
    f.info.bank.ok_or("bank unavailable")
);
capability!(
    DeadlineInfo,
    Context,
    Deadline,
    f,
    _i,
    f.info.deadline.ok_or("deadline unavailable")
);
