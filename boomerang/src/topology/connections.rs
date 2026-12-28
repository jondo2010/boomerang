//! Check endpoint roles and fixed widths before erasing the payload types.
use crate::builder::compiler::{
    PendingLink, PortId, TopologyAuthoringError, TopologyInput, TopologyOutput,
};
use std::{ops::Deref, time::Duration};

/// An input viewed from inside its owning reactor.
pub struct ParentInput<T>(pub(super) TopologyInput<T>);
/// An output viewed from inside its owning reactor.
pub struct ParentOutput<T>(pub(super) TopologyOutput<T>);

/// One wiring declaration, possibly covering several edges.
pub struct Connection {
    /// Defer dynamic shape errors until the builder consumes the declaration.
    links: Result<Vec<PendingLink>, TopologyAuthoringError>,
    /// Logical delay applied once to each expanded edge.
    delay: Duration,
}
impl Connection {
    /// Set the logical delay. Zero keeps the original tag.
    pub fn after(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }
    /// Construct an immediate connection without exposing partial batches.
    fn collect(
        build: impl FnOnce(&mut Vec<PendingLink>) -> Result<(), TopologyAuthoringError>,
    ) -> Self {
        let mut links = Vec::new();
        Self {
            links: build(&mut links).map(|()| links),
            delay: Duration::ZERO,
        }
    }
}

/// Materialize a complete batch before publication.
pub(super) fn expand(
    items: impl IntoIterator<Item = Connection>,
) -> Result<Vec<PendingLink>, TopologyAuthoringError> {
    let mut links = Vec::new();
    for item in items {
        for link in item.links? {
            links.push(link.after(item.delay)?);
        }
    }
    Ok(links)
}

/// Connect matching ports or banks in index order. Parent ports infer forwarding.
///
/// ```compile_fail
/// use boomerang::{prelude::*, builder::compiler::{TopologyInput, TopologyOutput}};
/// fn mismatch(a: &TopologyOutput<u32>, b: &TopologyInput<bool>) { connect(a,b); }
/// ```
/// ```compile_fail
/// use boomerang::{prelude::*, builder::compiler::TopologyInput};
/// fn reversed(a: &TopologyInput<u32>, b: &TopologyInput<u32>) { connect(a,b); }
/// ```
/// ```compile_fail
/// use boomerang::{prelude::*, builder::compiler::{TopologyInput, TopologyOutput}};
/// fn unequal(a: &[TopologyOutput<u32>;2], b: &[TopologyInput<u32>;3]) { connect(a,b); }
/// ```
pub fn connect<S: Deref, D: Deref>(source: S, destination: D) -> Connection
where
    S::Target: Pair<D::Target>,
{
    Connection::collect(|links| source.pair(&destination, links))
}

/// Send one scalar source to every member of a destination bank.
pub fn broadcast<S: Source, D: Deref>(source: &S, destination: D) -> Connection
where
    D::Target: Broadcast<S>,
{
    Connection::collect(|links| destination.broadcast_from(source, links))
}

/// Implemented only for compatible scalar endpoints and equal-rank bank pairs.
pub trait Pair<D: ?Sized> {
    /// Append each matching edge in declaration order.
    fn pair(&self, to: &D, links: &mut Vec<PendingLink>) -> Result<(), TopologyAuthoringError>;
}

/// A scalar output or a parent input.
pub trait Source {}
impl<T> Source for TopologyOutput<T> {}
impl<T> Source for ParentInput<T> {}

impl<T> Pair<TopologyInput<T>> for TopologyOutput<T> {
    fn pair(
        &self,
        to: &TopologyInput<T>,
        links: &mut Vec<PendingLink>,
    ) -> Result<(), TopologyAuthoringError> {
        links.push(PendingLink::connect(self, to));
        Ok(())
    }
}
impl<T> Pair<TopologyInput<T>> for ParentInput<T> {
    fn pair(
        &self,
        to: &TopologyInput<T>,
        links: &mut Vec<PendingLink>,
    ) -> Result<(), TopologyAuthoringError> {
        links.push(PendingLink::forward_input(&self.0, to));
        Ok(())
    }
}
impl<T> Pair<ParentOutput<T>> for TopologyOutput<T> {
    fn pair(
        &self,
        to: &ParentOutput<T>,
        links: &mut Vec<PendingLink>,
    ) -> Result<(), TopologyAuthoringError> {
        links.push(PendingLink::forward_output(self, &to.0));
        Ok(())
    }
}

/// A bank member can own a handle or borrow it from a non-contiguous row.
pub trait Member {
    /// Handle or inner dimension to pair.
    type Value;
    /// Borrow the projected value.
    fn value(&self) -> &Self::Value;
    /// Identify the first lane in a mismatch diagnostic.
    fn first_port(&self) -> Option<&PortId>;
}
impl<T: Member> Member for &T {
    type Value = T::Value;
    fn value(&self) -> &Self::Value {
        (*self).value()
    }
    fn first_port(&self) -> Option<&PortId> {
        (*self).first_port()
    }
}
/// Preserve the payload type across each scalar role.
macro_rules! scalar {
    ($handle:ident $(.$field:tt)?) => {
        impl<T> Member for $handle<T> {
            type Value=Self;
            fn value(&self)->&Self { self }
            fn first_port(&self)->Option<&PortId> { Some(self$(.$field)?.id()) }
        }
    }
}
scalar!(TopologyOutput);
scalar!(TopologyInput);
scalar!(ParentOutput.0);
scalar!(ParentInput.0);

/// Check widths before pairing. Keep the outer row index in nested errors.
fn pair_rows<S: Member, D: Member>(
    from: &[S],
    to: &[D],
    links: &mut Vec<PendingLink>,
) -> Result<(), TopologyAuthoringError>
where
    S::Value: Pair<D::Value>,
{
    if from.len() != to.len() {
        let label = |id: Option<&PortId>| id.map_or_else(|| "empty".into(), ToString::to_string);
        return Err(TopologyAuthoringError::Wiring(format!(
            "bank width mismatch: source {}, destination {} (first ports {} and {})",
            from.len(),
            to.len(),
            label(from.iter().find_map(Member::first_port)),
            label(to.iter().find_map(Member::first_port))
        )));
    }
    for (i, (a, b)) in from.iter().zip(to).enumerate() {
        a.value()
            .pair(b.value(), links)
            .map_err(|e| TopologyAuthoringError::Wiring(format!("row {i}: {e}")))?;
    }
    Ok(())
}

/// Pair one dimension. Fixed arrays on both sides share a single const parameter.
macro_rules! pair_banks {
    ($from:ty,$to:ty $(,$n:ident)?) => {
        impl<S:Member,D:Member $(,const $n:usize)?> Pair<$to> for $from
        where S::Value:Pair<D::Value> {
            fn pair(&self,to:&$to,links:&mut Vec<PendingLink>) -> Result<(),TopologyAuthoringError> {
                pair_rows(self,to,links)
            }
        }
    }
}
pair_banks!([S; N], [D; N], N);
pair_banks!([S; N], Vec<D>, N);
pair_banks!(Vec<S>, [D; N], N);
pair_banks!(Vec<S>, Vec<D>);
pair_banks!([S], [D; N], N);
pair_banks!([S], Vec<D>);
pair_banks!([S], [D]);
pair_banks!(Vec<S>, [D]);
pair_banks!([S; N], [D], N);

/// A bank whose leaves all accept the same scalar source.
pub trait Broadcast<S>: Receive<S> {}

/// Traverse every dimension of a broadcast destination.
pub trait Receive<S> {
    /// Expand one edge per destination.
    fn broadcast_from(
        &self,
        source: &S,
        links: &mut Vec<PendingLink>,
    ) -> Result<(), TopologyAuthoringError>;
}
impl<T, S: Pair<Self>> Receive<S> for TopologyInput<T> {
    fn broadcast_from(
        &self,
        source: &S,
        links: &mut Vec<PendingLink>,
    ) -> Result<(), TopologyAuthoringError> {
        source.pair(self, links)
    }
}
impl<T, S: Pair<Self>> Receive<S> for ParentOutput<T> {
    fn broadcast_from(
        &self,
        source: &S,
        links: &mut Vec<PendingLink>,
    ) -> Result<(), TopologyAuthoringError> {
        source.pair(self, links)
    }
}

impl<S, D: Receive<S>> Receive<S> for &D {
    fn broadcast_from(
        &self,
        source: &S,
        links: &mut Vec<PendingLink>,
    ) -> Result<(), TopologyAuthoringError> {
        (*self).broadcast_from(source, links)
    }
}

impl<D: Member, const N: usize> Member for [D; N] {
    type Value = Self;
    fn value(&self) -> &Self {
        self
    }
    fn first_port(&self) -> Option<&PortId> {
        self.iter().find_map(Member::first_port)
    }
}
impl<D: Member> Member for Vec<D> {
    type Value = Self;
    fn value(&self) -> &Self {
        self
    }
    fn first_port(&self) -> Option<&PortId> {
        self.iter().find_map(Member::first_port)
    }
}

/// Recurse through fixed and configuration-sized banks.
macro_rules! broadcast_bank {
    ($bank:ty $(,$n:ident)?) => {
        impl<S,D:Receive<S> $(, const $n:usize)?> Broadcast<S> for $bank {}
        impl<S,D:Receive<S> $(, const $n:usize)?> Receive<S> for $bank {
            fn broadcast_from(&self, source:&S, links:&mut Vec<PendingLink>) -> Result<(),TopologyAuthoringError> {
                for member in self.iter() { member.broadcast_from(source,links)?; }
                Ok(())
            }
        }
    }
}
broadcast_bank!([D; N], N);
broadcast_bank!(Vec<D>);
broadcast_bank!([D]);

/// Project bank rows in reactor-major order.
pub trait FlattenPorts<'a> {
    /// Scalar handle or reference to a handle in a dynamic row.
    type Lane: 'a;
    /// Borrow adjacent rows or collect references to separately allocated rows.
    fn flatten(&'a self) -> impl Deref<Target = [Self::Lane]>;
}
impl<'a, T: 'a, const M: usize> FlattenPorts<'a> for [[T; M]] {
    type Lane = T;
    fn flatten(&'a self) -> impl Deref<Target = [T]> {
        self.as_flattened()
    }
}
impl<'a, T: 'a> FlattenPorts<'a> for [Vec<T>] {
    type Lane = &'a T;
    fn flatten(&'a self) -> impl Deref<Target = [&'a T]> {
        self.iter().flatten().collect::<Vec<_>>()
    }
}
