//! Visits child reactors and indexed resource collections.
//!
//! A parent supplies the configuration for each [`Child`]. Only the public interface is visible to the parent.
//! Arrays have a fixed width. With the `builder` feature, a bank can also take its width from configuration.
//! [`Inputs`] preserves the original indices of present values. [`Outputs`] uses the same indices for publication.

use super::*;

/// Only the child's public surface enters the parent catalogue.
pub struct Child<R: Reactor> {
    /// Exposes the ports that the parent can connect.
    interface: R::Interface,
    /// Identifies the selected child implementation.
    implementation: TypeId,
    /// Provides a hosted factory when the implementation supports one.
    #[cfg(feature = "hosted")]
    registration: Option<Registration>,
    /// Collects the selected implementation on the build host.
    #[cfg(feature = "builder")]
    metadata: metadata::ChildMetadata,
    /// The selected adapter takes this value once after the parent configures its resources.
    config: core::cell::Cell<Option<R::Config>>,
}
impl<R: Reactor + 'static> Child<R>
where
    R::Config: 'static,
{
    /// Configure the public interface and retain the configuration for the default implementation.
    /// This step does not construct the child's reactor state.
    pub fn new(config: R::Config) -> Result<Self, Error>
    where
        R: Describe<Declaration = R>,
    {
        Self::with_implementation::<R>(config)
    }
    /// Construct a fixed child bank in order. Drop earlier children on the first error.
    #[doc(hidden)]
    pub fn __bank<const N: usize>(configs: [R::Config; N]) -> Result<[Self; N], Error>
    where
        R: Describe<Declaration = R>,
    {
        let mut members = [const { None }; N];
        for (slot, config) in members.iter_mut().zip(configs) {
            *slot = Some(Self::new(config)?);
        }
        // Both arrays have length N. Every slot now contains one configured child.
        Ok(members.map(Option::unwrap))
    }
    /// Choose a separate implementation for a declaration without a default state.
    pub fn with_implementation<I: Describe<Declaration = R>>(
        config: R::Config,
    ) -> Result<Self, Error> {
        Ok(Self {
            interface: R::interface(&config)?,
            implementation: TypeId::of::<I>(),
            #[cfg(feature = "hosted")]
            registration: I::registration(),
            #[cfg(feature = "builder")]
            metadata: metadata::ChildMetadata::of::<I>(),
            config: core::cell::Cell::new(Some(config)),
        })
    }
    /// Select a different implementation of the same declaration. Keep the interface and configuration.
    pub fn select<I: Describe<Declaration = R> + 'static>(mut self) -> Self {
        self.implementation = TypeId::of::<I>();
        #[cfg(feature = "hosted")]
        {
            self.registration = I::registration();
        }
        #[cfg(feature = "builder")]
        {
            self.metadata = metadata::ChildMetadata::of::<I>();
        }
        self
    }
}
impl<R: Reactor + 'static> Resource for Child<R>
where
    R::Config: 'static,
{
    fn payload_key(id: TypeId) -> Option<&'static str> {
        R::Interface::payload_key(id)
    }
    fn visit(&self, v: &mut dyn Visitor) {
        #[cfg(feature = "builder")]
        v.configured_child(
            self.implementation,
            #[cfg(feature = "hosted")]
            self.registration.clone(),
            self.metadata,
            &mut || {
                self.config
                    .take()
                    .map(|config| Box::new(config) as Box<dyn Any>)
            },
        );
        #[cfg(not(feature = "builder"))]
        v.child(self.implementation);
        v.child_config(&self.config);
        self.interface.visit(v);
        v.end_child();
    }
}

/// Visits each member with its index and collection width.
fn visit_slice<T: Resource>(items: &[T], v: &mut dyn Visitor) {
    for (i, item) in items.iter().enumerate() {
        v.index(i, items.len());
        item.visit(v);
        v.end_index()
    }
}
impl<T: Resource, const N: usize> Resource for [T; N] {
    #[cfg(feature = "persistence")]
    fn capability(id: TypeId) -> Option<PortCapability> {
        T::capability(id)
    }
    fn payload_key(id: TypeId) -> Option<&'static str> {
        T::payload_key(id)
    }
    fn visit(&self, v: &mut dyn Visitor) {
        visit_slice(self, v)
    }
}
/// A collection of resources whose width the builder determines during configuration.
/// Use an array when the width is a compile-time constant.
#[cfg(feature = "builder")]
pub struct Bank<T>(std::boxed::Box<[T]>);
#[cfg(feature = "builder")]
impl<T> Default for Bank<T> {
    fn default() -> Self {
        Self(Default::default())
    }
}
#[cfg(feature = "builder")]
impl<T> Bank<T> {
    /// Construct each member once in index order, from zero up to but excluding `width`.
    pub fn new(width: usize, make: impl FnMut(usize) -> T) -> Self {
        Self((0..width).map(make).collect())
    }
}
#[cfg(feature = "builder")]
impl<T: Resource> Resource for Bank<T> {
    fn payload_key(id: TypeId) -> Option<&'static str> {
        T::payload_key(id)
    }
    fn visit(&self, v: &mut dyn Visitor) {
        visit_slice(&self.0, v)
    }
}

/// Read the values present in an indexed input collection at the current tag.
pub struct Inputs<'a, T>(&'a [Member<'a>], PhantomData<T>);
impl<'a, T: 'static> Inputs<'a, T> {
    /// Return the number of members, including those without a value at this tag.
    pub fn width(&self) -> usize {
        self.0.len()
    }
    /// Visit present values in index order. Each pair retains the original member index.
    pub fn enumerate_present(&self) -> impl Iterator<Item = (usize, &'a T)> + '_ {
        self.0.iter().enumerate().filter_map(|(i, m)| {
            m.value
                .map(|v| (i, v.downcast_ref::<T>().expect("checked payload")))
        })
    }
}
/// Permission to publish values to individual members of an output collection.
pub struct Outputs<'a, T>(&'a Frame<'a>, ArgumentIndex, PhantomData<T>);
impl<T: crate::payload::Transfer> Outputs<'_, T> {
    /// Publish a value to one member. Return an error if the index is outside the collection.
    pub fn set(&mut self, index: usize, value: T) -> ReactionResult {
        let member = self.0.slots[self.1]
            .members
            .get(index)
            .ok_or("invalid index")?;
        self.0.retain(self.0.sink.publish(
            Destination {
                argument: self.1,
                member: Some(index),
                path: member.path,
            },
            &mut Some(value),
        ))
    }
}
impl<'a, T: 'static> Param<'a> for Inputs<'a, T> {
    type Access = check::Group<check::Read>;
    type Value = T;
    fn arg(path: &'static str, trigger: bool) -> Arg {
        Arg {
            bank: true,
            ..Option::<&T>::arg(path, trigger)
        }
    }
    fn get(f: &'a Frame<'a>, i: ArgumentIndex) -> Result<Self, Error> {
        let members = f.slots[i].members;
        if members
            .iter()
            .any(|m| m.value.is_some_and(|v| !v.is::<T>()))
        {
            return Err("wrong member type");
        }
        Ok(Self(members, PhantomData))
    }
}
impl<'a, T: 'static> Param<'a> for Outputs<'a, T> {
    type Access = check::Group<check::Write>;
    type Value = T;
    fn arg(path: &'static str, trigger: bool) -> Arg {
        Arg {
            bank: true,
            ..Out::<T>::arg(path, trigger)
        }
    }
    fn get(f: &'a Frame<'a>, i: ArgumentIndex) -> Result<Self, Error> {
        Ok(Self(f, i, PhantomData))
    }
}
