//! Resolve the private views used by a reactor's connection declarations.
use super::*;
use crate::Child;

/// Public interface viewed from inside the owning reactor.
pub type ReactorPorts<R> = <<R as Reactor>::Interface as ParentField>::Handle;
/// Direct children, grouped by their resource fields.
pub type ReactorChildren<R> = <<R as Reactor>::Resources as ChildField>::View;

/// Configured instances visible during the installation transaction.
pub type Directory = BTreeMap<String, Instance<ComponentPorts>>;
/// Preserve a typed declaration callback across erased implementation selection.
pub type Wiring = fn(&Directory, &str) -> Result<Vec<PendingLink>, TopologyAuthoringError>;

/// Bind only the immediate public surfaces for one declaration.
pub fn wire<R: Reactor>(
    tree: &Directory,
    path: &str,
) -> Result<Vec<PendingLink>, TopologyAuthoringError>
where
    R::Interface: ParentField,
    R::Resources: ChildField,
{
    let ports = R::Interface::parent(&tree[path].ports, "")?;
    let children = R::Resources::children(tree, path, "")?;
    let declarations = R::connections(&ports, &children);
    connections::expand(declarations)
}

/// Project an input or output as seen from inside its parent.
pub trait ParentField {
    /// Handle with the internal role.
    type Handle;
    /// Bind one field or interface.
    fn parent(ports: &ComponentPorts, name: &str) -> Result<Self::Handle, DeclarationError>;
}
impl ParentField for () {
    type Handle = ();
    fn parent(_: &ComponentPorts, _: &str) -> Result<(), DeclarationError> {
        Ok(())
    }
}
impl<T: 'static> ParentField for Input<T> {
    type Handle = ParentInput<T>;
    fn parent(ports: &ComponentPorts, name: &str) -> Result<Self::Handle, DeclarationError> {
        ports.input(name).map(ParentInput)
    }
}
impl<T: 'static> ParentField for Output<T> {
    type Handle = ParentOutput<T>;
    fn parent(ports: &ComponentPorts, name: &str) -> Result<Self::Handle, DeclarationError> {
        ports.output(name).map(ParentOutput)
    }
}
impl<T: ParentField> ParentField for Bank<T> {
    type Handle = Vec<T::Handle>;
    fn parent(ports: &ComponentPorts, name: &str) -> Result<Self::Handle, DeclarationError> {
        (0..ports.width(name))
            .map(|i| T::parent(ports, &format!("{name}[{i}]")))
            .collect()
    }
}
impl<T: ParentField, const N: usize> ParentField for [T; N] {
    type Handle = [T::Handle; N];
    fn parent(ports: &ComponentPorts, name: &str) -> Result<Self::Handle, DeclarationError> {
        Bank::<T>::parent(ports, name)?
            .try_into()
            .map_err(|_| DeclarationError::Port(name.into()))
    }
}

/// Collect a projected column with the width of the reactor bank.
pub trait Width {
    /// Fixed array or configuration-sized vector.
    type Column<T>: AsRef<[T]>;
    /// Preserve the number and order of members.
    fn column<T>(values: Vec<T>) -> Result<Self::Column<T>, DeclarationError>;
}
/// Compile-time reactor count.
pub struct Fixed<const N: usize>;
impl<const N: usize> Width for Fixed<N> {
    type Column<T> = [T; N];
    fn column<T>(values: Vec<T>) -> Result<[T; N], DeclarationError> {
        values.try_into().map_err(|v: Vec<T>| {
            DeclarationError::Port(format!("expected {N} children, found {}", v.len()))
        })
    }
}
/// Configuration-time reactor count.
pub struct Dynamic;
impl Width for Dynamic {
    type Column<T> = Vec<T>;
    fn column<T>(values: Vec<T>) -> Result<Vec<T>, DeclarationError> {
        Ok(values)
    }
}

/// Project a column for each declared port.
pub trait Columns: InterfacePorts {
    /// Derived bundle containing one bank per field.
    type Fields<W: Width>;
    /// Bind fields in member order.
    fn columns<W: Width>(members: &[&ComponentPorts]) -> Result<Self::Fields<W>, DeclarationError>;
}
impl Columns for () {
    type Fields<W: Width> = ();
    fn columns<W: Width>(_: &[&ComponentPorts]) -> Result<(), DeclarationError> {
        Ok(())
    }
}

/// Index a reactor bank by member or access its projected fields.
pub struct Members<I: Columns, W: Width> {
    /// Complete public handles in index order.
    rows: W::Column<I::Ports>,
    /// Views of the same port identities by field.
    fields: I::Fields<W>,
}
impl<I: Columns, W: Width> std::ops::Deref for Members<I, W> {
    type Target = I::Fields<W>;
    fn deref(&self) -> &Self::Target {
        &self.fields
    }
}
impl<I: Columns, W: Width> std::ops::Index<usize> for Members<I, W> {
    type Output = I::Ports;
    fn index(&self, i: usize) -> &Self::Output {
        &self.rows.as_ref()[i]
    }
}
impl<I: Columns, W: Width> Members<I, W> {
    /// Access adjacent members for chain or ring topologies.
    pub fn windows(&self, n: usize) -> std::slice::Windows<'_, I::Ports> {
        self.rows.as_ref().windows(n)
    }
    /// Visit each child in numeric order.
    pub fn iter(&self) -> std::slice::Iter<'_, I::Ports> {
        self.rows.as_ref().iter()
    }
    /// Resolve each child using its numeric position, independent of path sort order.
    fn bind(tree: &Directory, path: &str, name: &str) -> Result<Self, DeclarationError> {
        let ports: Vec<_> = (0..)
            .map_while(|i| {
                tree.get(&format!("{path}/{name}[{i}]"))
                    .map(|instance| &instance.ports)
            })
            .collect();
        Ok(Self {
            rows: W::column(
                ports
                    .iter()
                    .map(|p| I::ports(p))
                    .collect::<Result<_, _>>()?,
            )?,
            fields: I::columns::<W>(&ports)?,
        })
    }
}

/// Select child handles from a private resource tree.
pub trait ChildField {
    /// Only children expose port handles.
    type View;
    /// Resolve the children below a private resource field.
    fn children(tree: &Directory, path: &str, name: &str) -> Result<Self::View, DeclarationError>;
}
impl<R: Reactor> ChildField for Child<R>
where
    R::Interface: InterfacePorts,
{
    type View = <R::Interface as InterfacePorts>::Ports;
    fn children(tree: &Directory, path: &str, name: &str) -> Result<Self::View, DeclarationError> {
        let key = format!("{path}/{name}");
        R::Interface::ports(&tree.get(&key).ok_or(DeclarationError::Port(key))?.ports)
    }
}
impl<R: Reactor, const N: usize> ChildField for [Child<R>; N]
where
    R::Interface: Columns,
{
    type View = Members<R::Interface, Fixed<N>>;
    fn children(tree: &Directory, path: &str, name: &str) -> Result<Self::View, DeclarationError> {
        Members::bind(tree, path, name)
    }
}
impl<R: Reactor> ChildField for Bank<Child<R>>
where
    R::Interface: Columns,
{
    type View = Members<R::Interface, Dynamic>;
    fn children(tree: &Directory, path: &str, name: &str) -> Result<Self::View, DeclarationError> {
        Members::bind(tree, path, name)
    }
}

/// Select a view for a concrete field without requiring handwritten leaves to opt in.
pub struct Projection<T, const ENABLED: bool = true>(std::marker::PhantomData<T>);

/// A private resource has no child view unless its type supplies one.
pub trait Opaque {
    /// Fallback when the inherent constant is unavailable.
    const PROJECT: bool = false;
}
impl<T> Opaque for Projection<T> {}
impl<T: ChildField> Projection<T> {
    /// Inherent items take precedence over the fallback for child-bearing types.
    pub const PROJECT: bool = true;
}
impl<T> ChildField for Projection<T, false> {
    type View = ();
    fn children(_: &Directory, _: &str, _: &str) -> Result<(), DeclarationError> {
        Ok(())
    }
}
impl<T: ChildField> ChildField for Projection<T, true> {
    type View = T::View;
    fn children(tree: &Directory, path: &str, name: &str) -> Result<Self::View, DeclarationError> {
        T::children(tree, path, name)
    }
}

/// Resources without children expose no endpoints.
macro_rules! empty {
    ($($ty:ty),*)=>{$(impl ChildField for $ty {
        type View=();
        fn children(_: &Directory,_:&str,_:&str)->Result<(),DeclarationError>{Ok(())}
    })*}
}
empty!((), crate::Once, crate::Deadline, crate::Timer);
impl<T, const P: bool> ChildField for crate::Action<T, P> {
    type View = ();
    fn children(_: &Directory, _: &str, _: &str) -> Result<(), DeclarationError> {
        Ok(())
    }
}
impl<M: crate::Mode> ChildField for crate::Modes<M> {
    type View = ();
    fn children(_: &Directory, _: &str, _: &str) -> Result<(), DeclarationError> {
        Ok(())
    }
}

/// Append a nested resource or interface name.
pub fn field(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.into()
    } else {
        format!("{prefix}.{name}")
    }
}
