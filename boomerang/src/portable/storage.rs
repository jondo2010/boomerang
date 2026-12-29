//! Infer a closed sum of concrete port and action types from selected declarations.
//! The compiler removes the zero-sized witnesses before execution.
//!
//! Each selected declaration contributes the types from its public interface and private resources.
//! The generated layout combines those types into one payload set before it constructs the dispatcher.

use super::*;
use crate::check::{Access, Candidates, Missing, One};

/// Collect payload types from ports and actions in the selected declaration.
pub struct Ports;
impl Access for Ports {
    type Input<T> = One<T>;
    type Output<T> = One<T>;
    type Mode<M> = Missing;
    type Timer = Missing;
    type Action<T> = One<T>;
    type Context = Missing;
    type Bank = Ports;
}
/// Map a tree of payload candidates to concrete target storage.
pub trait Storage {
    /// Payload set that can hold any value from this subtree.
    type Values: PayloadSet;
}
impl Storage for Missing {
    type Values = Empty;
}
impl<T: PortPayload> Storage for One<T> {
    type Values = Value<T>;
}
impl<L: Storage, R: Storage> Storage for (L, R) {
    type Values = Either<L::Values, R::Values>;
}

/// Payload set for a declaration with no transferable values.
pub enum Empty {}
impl PayloadSet for Empty {
    fn schema(_: TypeId) -> Option<&'static str> {
        None
    }
    fn take(_: &mut dyn Publication) -> Result<Self, Error> {
        Err("unexpected payload")
    }
    fn borrow(&self) -> &dyn Any {
        match *self {}
    }
}
/// Storage for a single payload type.
pub struct Value<T>(T);
impl<T: PortPayload> PayloadSet for Value<T> {
    fn schema(id: TypeId) -> Option<&'static str> {
        schema::key::<T>(id)
    }
    fn take(value: &mut dyn Publication) -> Result<Self, Error> {
        value
            .option()
            .downcast_mut::<Option<T>>()
            .and_then(Option::take)
            .map(Self)
            .ok_or("invalid publication")
    }
    fn borrow(&self) -> &dyn Any {
        &self.0
    }
}

/// Store one value from either branch of the resource tree.
pub enum Either<L, R> {
    /// Value supplied by the left branch.
    Left(L),
    /// Value supplied by the right branch.
    Right(R),
}
impl<L: PayloadSet, R: PayloadSet> PayloadSet for Either<L, R> {
    fn schema(id: TypeId) -> Option<&'static str> {
        L::schema(id).or_else(|| R::schema(id))
    }
    fn take(value: &mut dyn Publication) -> Result<Self, Error> {
        if L::schema(value.payload()).is_some() {
            L::take(value).map(Self::Left)
        } else {
            R::take(value).map(Self::Right)
        }
    }
    fn borrow(&self) -> &dyn Any {
        match self {
            Self::Left(v) => v.borrow(),
            Self::Right(v) => v.borrow(),
        }
    }
}

/// Existing layout extended with one interface and its private resources.
type ExtendedLayout<V, T, U> = Layout<Either<V, <(T, U) as Storage>::Values>>;

/// Compile-time record of the payload types required by the selected implementations.
pub struct Layout<V>(PhantomData<V>);
impl<V: PayloadSet> Layout<V> {
    /// Start with the payload set selected by the caller.
    pub fn selected() -> Self {
        Self(PhantomData)
    }
    /// Include the public and private payload types of implementation `I`.
    pub fn include<I: Describe, T: Storage, U: Storage>(self) -> ExtendedLayout<V, T, U>
    where
        <I::Declaration as Reactor>::Interface: Candidates<Ports, T>,
        <I::Declaration as Reactor>::Resources: Candidates<Ports, U>,
    {
        Layout::selected()
    }
    /// Check the configured resources with this layout's payload set.
    /// Forward the schema-to-target method mapping to `bind` during verification.
    pub fn verify<I: ReactorImplementation>(
        &self,
        schema: &Schema,
        config: &<I::Declaration as Reactor>::Config,
        take: impl FnMut(&str, &dyn Any) -> bool,
        bind: impl FnMut(usize, MethodIndex),
    ) -> ReactionResult {
        schema.verify::<I, V>(config, take, bind)
    }
    /// Bind the completed layout to the supplied states and execution epoch.
    pub fn dispatch<T, const A: usize, const C: usize, const P: usize>(
        self,
        epoch: boomerang_runtime::time::ExecutionEpoch,
        states: T,
    ) -> Result<Dispatch<T, A, C, P, V>, Error> {
        Dispatch::new(epoch, states)
    }
}
