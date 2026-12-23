//! Payload storage for native and generated execution.
//!
//! A payload set maps local Rust types to stable schema keys.
//! Use [`crate::payload_set!`] to declare a closed set of variants.
//! Publication transfers the original value into storage. Readers borrow that value through [`PayloadSet::borrow`].

use super::*;

/// Map local types to stable keys and store one owned value.
/// Each key identifies exactly one payload contract across host and target.
pub trait PayloadSet: Sized + 'static {
    /// Return the stable schema key for a registered Rust type.
    fn schema(id: TypeId) -> Option<&'static str>;
    /// Resolve a schema key in the context of declaration `D`.
    /// The default implementation uses the same mapping for all declarations.
    fn schema_for<D: Reactor>(id: TypeId) -> Option<&'static str> {
        Self::schema(id)
    }
    /// Move the published value into the matching variant. Reject absent or unregistered values.
    fn take(value: &mut dyn Publication) -> Result<Self, Error>;
    /// Borrow the stored value with its original Rust type identity.
    fn borrow(&self) -> &dyn Any;
}

/// Declare the payload variants, storage and stable schema keys together.
/// A duplicate type or key invalidates the corresponding entries.
#[macro_export]
macro_rules! payload_set {
    ($vis:vis enum $name:ident { $($variant:ident($ty:ty) => $key:literal),+ $(,)? }) => {
        /// An owned payload selected from the registered schema keys.
        $vis enum $name {
            $(
                #[doc = concat!("A value of type `", stringify!($ty), "` with schema key `", $key, "`.")]
                $variant($ty)
            ),+
        }
        impl $crate::PayloadSet for $name {
            fn schema(id: core::any::TypeId) -> Option<&'static str> {
                let entries = [ $((core::any::TypeId::of::<$ty>(), $key)),+ ];
                let &(_,key) = entries.iter().find(|(ty,_)| *ty == id)?;
                if key.is_empty() || entries.iter().filter(|(ty,k)| *ty==id || *k==key).count()!=1 {
                    return None;
                }
                Some(key)
            }
            fn take(value: &mut dyn $crate::Publication) -> Result<Self,$crate::Error> {
                let value=value.option();
                $(if let Some(v)=value.downcast_mut::<Option<$ty>>() {
                    return v.take().map(Self::$variant).ok_or("absent output");
                })+
                Err("unregistered payload")
            }
            fn borrow(&self) -> &dyn core::any::Any {
                match self { $(Self::$variant(v)=>v),+ }
            }
        }
    }
}

payload_set! {
    pub enum StandardPayloads {
        Unsigned(u32) => "boomerang/u32/v1",
        Signed(i32) => "boomerang/i32/v1",
        Flag(bool) => "boomerang/bool/v1",
        Counter(u64) => "boomerang/u64/v1",
        Real(f64) => "boomerang/f64/v1",
    }
}

/// A staged value. Only the hosted driver requests boxed ownership.
#[doc(hidden)]
pub trait Publication {
    /// Borrow the typed option so the adapter can take an accepted value.
    fn option(&mut self) -> &mut dyn Any;
    /// Identify the payload type even after transfer.
    fn payload(&self) -> TypeId;
    /// Take the value for hosted storage. Return an error if the slot is empty.
    #[cfg(feature = "hosted")]
    fn boxed(&mut self) -> Result<Box<dyn Any + Send + Sync>, Error>;
}
impl<T: Transfer> Publication for Option<T> {
    fn option(&mut self) -> &mut dyn Any {
        self
    }
    fn payload(&self) -> TypeId {
        TypeId::of::<T>()
    }
    #[cfg(feature = "hosted")]
    fn boxed(&mut self) -> Result<Box<dyn Any + Send + Sync>, Error> {
        Ok(Box::new(self.take().ok_or("absent output")?))
    }
}

/// Values that the selected binding can transfer between reaction frames.
#[cfg(feature = "hosted")]
pub trait Transfer: Send + Sync + 'static {}
#[cfg(feature = "hosted")]
impl<T: Send + Sync + 'static> Transfer for T {}
/// Constrained bindings keep values local.
#[cfg(not(feature = "hosted"))]
pub trait Transfer: 'static {}
#[cfg(not(feature = "hosted"))]
impl<T: 'static> Transfer for T {}
