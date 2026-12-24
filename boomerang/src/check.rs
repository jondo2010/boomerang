//! Type witnesses for the authoring macros. No values enter the executable.
//! The witness identifies a route through the two resource trees. Rust must
//! find one route by role before the parameter can constrain its payload.
use super::*;

/// End of a resource path.
pub struct End;
/// Select field `Name` before following the remaining path.
pub struct Named<Name, Tail>(PhantomData<(Name, Tail)>);
/// Descend into a collection member.
pub struct Index<Tail>(PhantomData<Tail>);
/// One byte of a field name encoded by the authoring macro.
pub struct Byte<const B: u8>;

/// Search the public interface along route `I`.
pub struct Public<I>(PhantomData<I>);
/// Search the private resources along route `I`.
pub struct Private<I>(PhantomData<I>);
/// Start path resolution at declaration `D`.
pub struct Root<D>(PhantomData<D>);

/// Read a payload at the current tag.
pub struct Read;
/// Publish to a writable port.
pub struct Write;
/// Submit an action value.
pub struct Schedule;
/// Test for a timer tick or action occurrence.
pub struct Presence;
/// Identify a resource that can activate a reaction.
pub struct Trigger;
/// Select a declared start deadline.
pub struct Limit;
/// Obtain an invocation capability from the adapter.
pub struct Context;
/// Select a mode transition.
pub struct Transition;
/// Apply access `A` to a collection of resources.
pub struct Group<A>(PhantomData<A>);

/// Prove that a path grants the requested access and exposes the selected payload type.
#[diagnostic::on_unimplemented(
    message = "no resource matches this path and access",
    note = "check the field name, port direction and child boundary"
)]
pub trait Select<Access, Path, Route, Value> {}

impl<D: Reactor, A, P, I, T> Select<A, P, Public<I>, T> for Root<D> where
    D::Interface: Select<A, P, I, T>
{
}
impl<D: Reactor, A, P, I, T> Select<A, P, Private<I>, T> for Root<D> where
    D::Resources: Select<A, P, I, T>
{
}
// An implicit search stops at a child. Only explicitly selected child ports
// participate, with access reversed relative to the child's own methods.
/// Translate a parent's access to the child's side of a public port.
pub trait ChildAccess {
    /// Access that the child uses for the same port.
    type Local;
}
impl ChildAccess for Read {
    type Local = Write;
}
impl ChildAccess for Write {
    type Local = Read;
}
impl<A: ChildAccess, R: Reactor, N, P, I, T> Select<A, Named<N, P>, I, T> for Child<R> where
    R::Interface: Select<A::Local, Named<N, P>, I, T>
{
}
impl<R: Reactor, N, P, I, T> Select<Trigger, Named<N, P>, I, T> for Child<R> where
    R::Interface: Select<Write, Named<N, P>, I, T>
{
}

impl<T> Select<Read, End, (), T> for Input<T> {}
impl<T> Select<Write, End, (), T> for Output<T> {}
impl<T> Select<Trigger, End, (), ()> for Input<T> {}
impl<T, const B: bool> Select<Read, End, (), T> for Action<T, B> {}
impl<T, const B: bool> Select<Schedule, End, (), T> for Action<T, B> {}
impl<T, const B: bool> Select<Presence, End, (), ()> for Action<T, B> {}
impl<T, const B: bool> Select<Trigger, End, (), ()> for Action<T, B> {}
impl Select<Presence, End, (), ()> for Timer {}
impl Select<Trigger, End, (), ()> for Timer {}
impl Select<Presence, End, (), ()> for Once {}
impl Select<Trigger, End, (), ()> for Once {}
impl Select<Limit, End, (), ()> for Deadline {}

/// Implement selection for one member or an entire resource collection.
macro_rules! collection {
    ([$($gen:tt)*] $ty:ty) => {
        impl<$($gen)* A,P,I,V> Select<A,Index<P>,Index<I>,V> for $ty where T:Select<A,P,I,V>{}
        impl<$($gen)* I,V> Select<Trigger,End,Group<I>,V> for $ty where T:Select<Trigger,End,I,V>{}
        impl<$($gen)* A,P,I,V> Select<Group<A>,P,Group<I>,V> for $ty where T:Select<A,P,I,V>{}
    }
}
collection!([T,const N:usize,] [T;N]);
#[cfg(feature = "builder")]
collection!([T,] Bank<T>);

/// Require the parameter and selected resource to have identical payload types.
#[diagnostic::on_unimplemented(
    message = "reaction parameter has an incompatible payload",
    note = "the selected resource and parameter must have the same payload type"
)]
pub trait Same<T> {}
impl<T> Same<T> for T {}

/// Access that can supply a readable parameter.
#[diagnostic::on_unimplemented(message = "expected a readable parameter for this binding")]
pub trait Readable {}
impl Readable for Read {}
impl Readable for Presence {}
impl Readable for Group<Read> {}
/// Access that can receive a published value.
#[diagnostic::on_unimplemented(message = "expected a writable parameter for this binding")]
pub trait Writable {}
impl Writable for Write {}
impl Writable for Group<Write> {}

/// Check the access marker for a read annotation.
pub fn check_read<A: Readable>() {}
/// Check the access marker for a write annotation.
pub fn check_write<A: Writable>() {}
/// Require the parameter to accept action scheduling requests.
pub fn check_schedule<A: Same<Schedule>>() {}
/// Require the parameter to accept mode transition requests.
pub fn check_transition<A: Same<Transition>>() {}

/// Check an explicit parameter path and its payload type.
pub fn bind<'a, D: Reactor, A: Param<'a>, P, I, T>()
where
    Root<D>: Select<A::Access, P, I, T>,
    T: Same<A::Value>,
{
}
/// Check a selected resource without constructing a callback argument.
pub fn resource<D: Reactor, A, P, I, T>()
where
    Root<D>: Select<A, P, I, T>,
{
}
// A field contributes zero or one candidate per access. Fold the product
// without considering the requested payload. Only a singleton exposes a type.
/// No field offers the requested access.
pub struct Missing;
/// Exactly one field offers the requested access with payload `T`.
pub struct One<T>(PhantomData<T>);
/// Several fields match. The caller must supply a path.
pub struct Multiple;

/// Combine candidate counts while retaining a payload type only for a unique match.
pub trait Count {
    /// Combine the counts from two branches of the resource tree.
    type Plus<R: Count>: Count;
    /// Add one candidate with payload `T`.
    type WithOne<T>: Count;
}
impl Count for Missing {
    type Plus<R: Count> = R;
    type WithOne<T> = One<T>;
}
impl<T> Count for One<T> {
    type Plus<R: Count> = R::WithOne<T>;
    type WithOne<U> = Multiple;
}
impl Count for Multiple {
    type Plus<R: Count> = Multiple;
    type WithOne<T> = Multiple;
}
/// Reduce a tree of resource candidates to a count.
pub trait Fold {
    /// Number of matches and the payload type of a unique match.
    type Result: Count;
}
impl Fold for Missing {
    type Result = Self;
}
impl<T> Fold for One<T> {
    type Result = Self;
}
impl<L: Fold, R: Fold> Fold for (L, R) {
    type Result = <L::Result as Count>::Plus<R::Result>;
}

/// Select the candidates that each resource kind contributes to a parameter search.
pub trait Access {
    /// Candidates from an input port.
    type Input<T>: Fold;
    /// Candidates from an output port.
    type Output<T>: Fold;
    /// Candidates from a group of modes.
    type Mode<M>: Fold;
    /// Candidates from a periodic or one-shot timer.
    type Timer: Fold;
    /// Candidates from a logical or physical action.
    type Action<T>: Fold;
    /// Candidates supplied by the invocation context.
    type Context: Fold;
    /// Access to apply to a collection member.
    type Bank: Access;
}
/// Map a parameter role to its candidate types.
macro_rules! access {
    ($role:ty, $input:ty, $output:ty, $timer:ty, $action:ty, $ctx:ty, $bank:ty) => {
        impl Access for $role {
            type Input<T> = $input;
            type Output<T> = $output;
            type Mode<M> = Missing;
            type Timer = $timer;
            type Action<T> = $action;
            type Context = $ctx;
            type Bank = $bank;
        }
    };
}
/// Search for a mode group in the declaration.
pub struct ModeGroup;
impl Access for ModeGroup {
    type Mode<M> = One<M>;
    type Input<T> = Missing;
    type Output<T> = Missing;
    type Timer = Missing;
    type Action<T> = Missing;
    type Context = Missing;
    type Bank = Ignore;
}

/// Check the selector against the unique private mode group.
pub fn mode<D: Reactor, M: Mode, L: Fold>(_: M)
where
    D::Resources: Candidates<ModeGroup, L>,
    L::Result: Unique<Payload = M>,
{
}

/// Exclude all resources below this point from inference.
pub struct Ignore;
access!(Ignore, Missing, Missing, Missing, Missing, Missing, Ignore);
access!(Read, One<T>, Missing, Missing, One<T>, Missing, Ignore);
access!(Write, Missing, One<T>, Missing, Missing, Missing, Ignore);
access!(
    Presence,
    Missing,
    Missing,
    One<()>,
    One<()>,
    Missing,
    Ignore
);
access!(Schedule, Missing, Missing, Missing, One<T>, Missing, Ignore);
access!(Context, Missing, Missing, Missing, Missing, One<()>, Ignore);
access!(
    Group<Read>,
    Missing,
    Missing,
    Missing,
    Missing,
    Missing,
    Read
);
access!(
    Group<Write>,
    Missing,
    Missing,
    Missing,
    Missing,
    Missing,
    Write
);

/// Describe the candidate tree for access `A` without inspecting parameter names.
pub trait Candidates<A: Access, Tree> {}
impl<A: Access, T> Candidates<A, A::Input<T>> for Input<T> {}
impl<A: Access, T> Candidates<A, A::Output<T>> for Output<T> {}
impl<A: Access, T, const P: bool> Candidates<A, A::Action<T>> for Action<T, P> {}
impl<A: Access> Candidates<A, A::Timer> for Timer {}
impl<A: Access> Candidates<A, A::Timer> for Once {}
impl<A: Access> Candidates<A, Missing> for () {}
impl<A: Access> Candidates<A, Missing> for Deadline {}
impl<A: Access, M> Candidates<A, A::Mode<M>> for Modes<M> {}
impl<A: Access, R: Reactor> Candidates<A, Missing> for Child<R> {}
impl<A: Access, T, const N: usize, V> Candidates<A, V> for [T; N] where T: Candidates<A::Bank, V> {}
#[cfg(feature = "builder")]
impl<A: Access, T, V> Candidates<A, V> for Bank<T> where T: Candidates<A::Bank, V> {}

/// Expose the payload only when structural inference finds one candidate.
#[diagnostic::on_unimplemented(
    message = "cannot infer a unique resource for this reaction parameter",
    note = "select an eligible field with #[trigger(path)], #[read(path)], #[write(path)] or #[schedule(path)]"
)]
pub trait Unique {
    /// Payload type of the sole candidate.
    type Payload;
}
impl<T> Unique for One<T> {
    type Payload = T;
}

/// Resolve an implicit parameter by access before checking its payload type.
pub fn infer<'a, D: Reactor, P: Param<'a>, L: Fold, R: Fold>()
where
    P::Access: Access,
    D::Interface: Candidates<P::Access, L>,
    D::Resources: Candidates<P::Access, R>,
    ((L, R), <P::Access as Access>::Context): Fold,
    <((L, R), <P::Access as Access>::Context) as Fold>::Result: Unique,
    <<((L, R), <P::Access as Access>::Context) as Fold>::Result as Unique>::Payload: Same<P::Value>,
{
}

// A named read contributes to the count but cannot be an implicit trigger.
/// Describe how a parameter contributes to activation inference.
pub trait Activation {
    /// Candidate count for this access marker.
    type Source: Fold;
}
impl Activation for Read {
    type Source = One<Trigger>;
}
impl Activation for Presence {
    type Source = One<Trigger>;
}
impl Activation for Group<Read> {
    type Source = One<Trigger>;
}
impl Activation for Write {
    type Source = Missing;
}
impl Activation for Group<Write> {
    type Source = Missing;
}
impl Activation for Context {
    type Source = Missing;
}
impl Activation for Schedule {
    type Source = Missing;
}
impl Activation for Transition {
    type Source = Missing;
}

/// Require one eligible trigger when the reaction declares no explicit source.
#[diagnostic::on_unimplemented(
    message = "select an activation source for this reaction",
    note = "use #[reaction(path)] or #[trigger(path)] on a readable parameter"
)]
pub trait SoleTrigger {}
impl SoleTrigger for One<Trigger> {}
/// Check the combined trigger candidates for an implicit activation.
pub fn activation<F: Fold>()
where
    F::Result: SoleTrigger,
{
}

/// Resolve the named field through an equality constraint. This keeps private
/// mode and child types out of the public associated type definitions.
pub trait FieldType {
    /// Type recovered from the field equality constraint.
    type Concrete;
}
impl<T> FieldType for T {
    type Concrete = T;
}

/// Project a concrete resource type from the same field name used by the authoring checks.
pub trait Field<Name> {
    /// Resource type at the selected field.
    type Resource;
}

/// Payload accepted by a logical or physical action.
pub trait ActionValue {
    /// Payload scheduled on this action.
    type Value;
}
impl<T, const PHYSICAL: bool> ActionValue for Action<T, PHYSICAL> {
    type Value = T;
}

/// Payload owned by one port or a lane of a fixed port array.
pub trait PortValue {
    /// Payload transferred through this port.
    type Value;
}
impl<T> PortValue for Input<T> {
    type Value = T;
}
impl<T> PortValue for Output<T> {
    type Value = T;
}
impl<T: PortValue, const N: usize> PortValue for [T; N] {
    type Value = T::Value;
}
