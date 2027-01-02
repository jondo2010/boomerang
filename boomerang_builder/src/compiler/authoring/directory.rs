//! Parent-first installation order is independent of the final Enclave's reactor order.
use super::{
    ComponentInstanceId, ComponentPorts, ConfiguredComponent, Instance, TopologyAuthoringError,
};
use crate::authoring::BankProjection;
use std::{borrow::Borrow, collections::BTreeMap, sync::Arc};
use tinymap::TinyMap;

/// Process-local identity of the tree issuing pending node handles.
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
struct TreeOwner(std::num::NonZeroU64);

tinymap::key_type!(
    /// Local position during installation, before placement assigns reactor indices.
    pub(super) InstanceKey
);

/// One installed instance with its immediate children.
#[derive(Debug)]
struct Node {
    /// Authored path retained for explicit lookup across installation transactions.
    path: Arc<str>,
    /// The instance owns its projected port handles.
    instance: Instance<ComponentPorts>,
    /// Local name at the declaration boundary.
    name: Arc<str>,
    /// Bank membership retained when this directory is merged.
    projection: Option<BankProjection>,
    /// Explicit parent link, retained when directories merge.
    parent: Option<InstanceKey>,
    /// Direct children in canonical order.
    children: Vec<InstanceKey>,
    /// Numeric bank order is independent of lexical path order.
    banks: Vec<ChildBank>,
}

/// Numeric child indices within a single named bank.
#[derive(Debug)]
struct ChildBank {
    /// Field containing the bank.
    name: Box<str>,
    /// Each index references the installed child in this directory.
    members: TinyMap<super::BankPosition, Option<InstanceKey>>,
}

/// An installed instance and its direct children within one installation transaction.
#[derive(Clone, Copy)]
pub struct InstanceView<'a> {
    /// Owner of all child keys.
    directory: &'a InstanceDirectory,
    /// Selected parent row.
    node: &'a Node,
}

impl<'a> InstanceView<'a> {
    /// Access the selected instance and its public ports.
    pub fn instance(self) -> &'a Instance<ComponentPorts> {
        &self.node.instance
    }

    /// Count distinct children accepted by the tree builder.
    pub(super) fn child_count(self) -> usize {
        self.node.children.len()
    }

    /// Select a direct child by local resource name.
    pub fn child(self, name: &str) -> Option<Self> {
        let keys = &self.node.children;
        let position = keys
            .binary_search_by(|&key| self.directory.nodes[key].name.as_ref().cmp(name))
            .ok()?;
        Some(self.directory.at(keys[position]))
    }

    /// Visit a child bank in numeric order.
    pub fn bank(self, name: &str) -> impl Iterator<Item = Self> {
        self.node
            .banks
            .binary_search_by(|bank| bank.name.as_ref().cmp(name))
            .ok()
            .into_iter()
            .flat_map(move |i| self.node.banks[i].members.values())
            .map(move |key| self.directory.at(key.expect("complete child bank")))
    }
}

/// Installed interfaces in parent-first order. Keys stay private to this directory.
#[derive(Debug, Default)]
pub struct InstanceDirectory {
    /// Index used at the boundary with named declarations.
    names: BTreeMap<Arc<str>, InstanceKey>,
    /// Each row owns one interface.
    nodes: TinyMap<InstanceKey, Node>,
}

impl InstanceDirectory {
    /// Resolve a slash-separated path at the authoring boundary.
    pub fn get(&self, path: &str) -> Option<&Instance<ComponentPorts>> {
        self.view(path).map(InstanceView::instance)
    }

    /// Resolve the parent once before wiring its resource tree.
    pub fn view(&self, path: &str) -> Option<InstanceView<'_>> {
        Some(self.at(*self.names.get(path)?))
    }

    /// Resolve a key issued by this directory.
    pub(super) fn at(&self, key: InstanceKey) -> InstanceView<'_> {
        InstanceView {
            directory: self,
            node: &self.nodes[key],
        }
    }

    /// Record one installed node. Canonical traversal keeps sibling names sorted.
    pub(super) fn insert(
        &mut self,
        path: Arc<str>,
        name: Arc<str>,
        parent: Option<InstanceKey>,
        projection: Option<BankProjection>,
        instance: Instance<ComponentPorts>,
    ) -> InstanceKey {
        let key = self.nodes.insert(Node {
            path: path.clone(),
            name: name.clone(),
            parent,
            projection: projection.clone(),
            instance,
            children: Vec::new(),
            banks: Vec::new(),
        });
        if let Some(parent) = parent {
            let node = &mut self.nodes[parent];
            node.children.push(key);
            if let Some(projection) = projection {
                let base = projection.base.as_ref();
                let index = super::position(projection.member);
                let position = node
                    .banks
                    .binary_search_by(|bank| bank.name.as_ref().cmp(base))
                    .unwrap_or_else(|i| {
                        node.banks.insert(
                            i,
                            ChildBank {
                                name: base.into(),
                                members: super::bank_slots(projection.member),
                            },
                        );
                        i
                    });
                node.banks[position].members[index] = Some(key);
            }
        }
        self.names.insert(path, key);
        key
    }

    /// Incorporate another committed tree. The destination issues its own keys.
    #[doc(hidden)]
    pub fn extend(&mut self, tree: Self) {
        if self.nodes.is_empty() {
            *self = tree;
            return;
        }
        let mut remap = TinyMap::<InstanceKey, InstanceKey>::with_capacity(tree.nodes.len());
        for (_, node) in tree.nodes {
            let parent = node.parent.map(|key| remap[key]);
            let key = self.insert(node.path, node.name, parent, node.projection, node.instance);
            remap.insert(key);
        }
    }

    /// Visit the installed instances in declaration order.
    pub fn values(&self) -> impl Iterator<Item = &Instance<ComponentPorts>> {
        self.nodes.values().map(|node| &node.instance)
    }

    /// Transfer the instances in declaration order.
    pub fn into_values(self) -> impl Iterator<Item = Instance<ComponentPorts>> {
        self.nodes.into_iter().map(|(_, node)| node.instance)
    }
}

tinymap::key_type!(
    /// Collection order can differ from parent-first installation order.
    pub(super) PendingInstance
);

/// Resolve a component's links after the builder installs its children.
pub type ComponentWiring =
    fn(InstanceView<'_>) -> Result<Vec<super::PendingLink>, super::TopologyAuthoringError>;

/// A parent handle issued by a single component tree.
#[derive(Clone, Debug)]
pub struct TreeNode {
    /// Reject keys from other trees before indexing.
    owner: TreeOwner,
    /// Local position in the collection.
    key: PendingInstance,
    /// Author-facing name for diagnostics and explicit lookup.
    path: Arc<str>,
    /// Stable instance identity built from parent segments.
    id: ComponentInstanceId,
}

impl TreeNode {
    /// Stable identity for target bindings and factories.
    pub fn id(&self) -> &ComponentInstanceId {
        &self.id
    }
    /// Slash-separated authored name.
    pub fn path(&self) -> &str {
        &self.path
    }
}

/// One declaration and the frontend data that must follow it through installation.
pub(super) struct Pending<T, D> {
    /// Direct link to a previously collected parent.
    pub(super) parent: Option<PendingInstance>,
    /// Local resource field, including any declared bank index.
    pub(super) name: Arc<str>,
    /// Authored path for lookup.
    pub(super) path: Arc<str>,
    /// Stable identity for the installed component.
    pub(super) id: ComponentInstanceId,
    /// Position and activation mode in the parent declaration.
    pub(super) bank: Option<BankProjection>,
    /// Parent mode identity, if this child is scoped.
    pub(super) scope: Option<super::ModeId>,
    /// Validated component definition.
    pub(super) component: D,
    /// Optional child connections.
    pub(super) wire: Option<ComponentWiring>,
    /// Frontend-owned data, such as a deferred factory.
    data: T,
}

/// Collect each parent before its children for atomic installation.
/// Move definitions into the tree or pass references to reuse definitions across instances.
pub struct ComponentTreeBuilder<T, D = ConfiguredComponent> {
    /// Shared identity for parent handles.
    owner: TreeOwner,
    /// Keep canonical path order independent of the frontend's traversal order.
    order: BTreeMap<Arc<str>, PendingInstance>,
    /// Each slot holds a definition and owns its frontend data.
    nodes: tinymap::HeapTinyMapBuilder<PendingInstance, Pending<T, D>>,
}

impl<T, D> Default for ComponentTreeBuilder<T, D> {
    fn default() -> Self {
        Self {
            owner: TreeOwner(crate::compiler::new_owner()),
            order: BTreeMap::new(),
            nodes: tinymap::HeapTinyMapBuilder::heap(),
        }
    }
}

impl<T, D: Borrow<ConfiguredComponent>> ComponentTreeBuilder<T, D> {
    /// Attach a scalar child or a bank member from this parent's definition.
    pub fn insert_child(
        &mut self,
        parent: &TreeNode,
        child: &crate::authoring::ChildHandle,
        component: D,
        wire: Option<ComponentWiring>,
        data: T,
    ) -> Result<TreeNode, TopologyAuthoringError> {
        let declaration = self
            .pending(parent)?
            .component
            .borrow()
            .declared_child(child)
            .ok_or(TopologyAuthoringError::ForeignHandle)?;
        let local = declaration.name.clone();
        let projection = declaration.projection.clone();
        let scope = declaration.mode.clone();
        self.attach(
            Some(parent),
            local,
            (projection, scope),
            component,
            wire,
            data,
        )
    }

    /// Borrow the data attached to a node issued by this tree.
    pub fn data_for(&self, node: &TreeNode) -> Result<&T, TopologyAuthoringError> {
        Ok(&self.pending(node)?.data)
    }

    /// Verify tree ownership before indexing the pending nodes.
    fn pending(&self, node: &TreeNode) -> Result<&Pending<T, D>, TopologyAuthoringError> {
        if self.owner != node.owner {
            return Err(TopologyAuthoringError::ForeignHandle);
        }
        self.nodes
            .get(node.key)
            .ok_or(TopologyAuthoringError::ForeignHandle)
    }

    /// Insert a root or resolve a local child name from an imported declaration.
    pub fn insert(
        &mut self,
        parent: Option<&TreeNode>,
        name: &str,
        component: D,
        wire: Option<ComponentWiring>,
        data: T,
    ) -> Result<TreeNode, TopologyAuthoringError> {
        let metadata = if let Some(parent) = parent {
            let child = self.pending(parent)?.component.borrow().child(name)?;
            (child.projection.clone(), child.mode.clone())
        } else {
            (None, None)
        };
        self.attach(parent, name.into(), metadata, component, wire, data)
    }

    /// Record a validated parent link and its local declaration.
    fn attach(
        &mut self,
        parent: Option<&TreeNode>,
        name: Arc<str>,
        (bank, mode): (Option<BankProjection>, Option<Box<str>>),
        component: D,
        wire: Option<ComponentWiring>,
        data: T,
    ) -> Result<TreeNode, TopologyAuthoringError> {
        if name.contains('/') {
            return Err(TopologyAuthoringError::Wiring(format!(
                "expected a local component name: {name}"
            )));
        }
        let (path, id, scope): (Arc<str>, _, _) = match parent {
            Some(parent) => {
                let scope = mode
                    .as_deref()
                    .map(|mode| {
                        parent
                            .id
                            .path()
                            .append_name(mode)
                            .map(super::ModeId::from_path)
                    })
                    .transpose()?;
                (
                    format!("{}/{name}", parent.path).into(),
                    ComponentInstanceId::from_path(super::import::port_path(
                        parent.id.path(),
                        &name,
                    )?),
                    scope,
                )
            }
            None => (
                name.clone(),
                ComponentInstanceId::from_path(super::StablePath::from_name(name.as_ref())?),
                None,
            ),
        };
        let std::collections::btree_map::Entry::Vacant(slot) = self.order.entry(path.clone())
        else {
            return Err(TopologyAuthoringError::Wiring(format!(
                "duplicate child {path}"
            )));
        };
        let key = self
            .nodes
            .try_insert(Pending {
                parent: parent.map(|p| p.key),
                name,
                path: path.clone(),
                id: id.clone(),
                bank,
                scope,
                component,
                wire,
                data,
            })
            .map_err(super::DeclarationError::from)?;
        slot.insert(key);
        Ok(TreeNode {
            key,
            owner: self.owner,
            path,
            id,
        })
    }

    /// Read declarations in canonical parent-first order.
    pub(super) fn ordered(&self) -> impl Iterator<Item = (PendingInstance, &Pending<T, D>)> {
        self.order
            .values()
            .map(|&key| (key, self.nodes.get(key).expect("key issued by this tree")))
    }

    /// Inspect frontend data before committing the tree.
    pub fn data(&self) -> impl Iterator<Item = &T> {
        self.ordered().map(|(_, node)| &node.data)
    }

    /// Transfer frontend data in collection order.
    pub fn into_data(self) -> impl Iterator<Item = (ComponentInstanceId, T)> {
        self.nodes
            .seal()
            .into_values()
            .map(|node| (node.id, node.data))
    }
}
