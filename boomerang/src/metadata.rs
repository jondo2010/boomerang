//! Collect configured metadata without constructing an executable export.
//!
//! The build host visits each configured child and records its target initializer.
//! The compiler uses the resulting tree to select implementations and check resource bounds.
//! Target initialization remains separate from metadata collection.

use crate::builder::authoring::{ChildHandle, RootConfig, TargetBinding};
use crate::builder::compiler::*;
use crate::builder::DescriptorBounds;
use crate::topology::InterfacePorts;
use crate::Resource;
use crate::{plan, Describe, Reactor};
use anyhow::Context;
use anyhow::{ensure, Result};
use std::{
    any::{Any, TypeId},
    collections::BTreeMap,
};

/// Looks up the payload key in public ports and private resources.
pub(crate) fn schema_for<D: Reactor>(id: TypeId) -> Option<&'static str> {
    D::Interface::payload_key(id).or_else(|| D::Resources::payload_key(id))
}

/// Accumulates a component tree before topology installation.
struct Collection {
    /// Components indexed by full instance path.
    tree: ComponentTreeBuilder<()>,
    /// Target initializer details by instance identity.
    bindings: BTreeMap<ComponentInstanceId, TargetBinding>,
    /// Implementation stack for recursive child detection.
    ancestors: Vec<TypeId>,
    /// Storage limits for each resolved descriptor.
    bounds: DescriptorBounds,
    /// Contract policy for every selected child.
    identity: crate::topology::Identity,
}

/// Type-erased traversal stays on the build host.
#[derive(Clone, Copy)]
#[doc(hidden)]
pub struct ChildMetadata(
    fn(&mut Collection, &TreeNode, &ChildHandle, &str, &dyn Any) -> Result<()>,
);
impl ChildMetadata {
    /// Captures the implementation that checks the erased child configuration.
    pub(crate) fn of<I: Describe>() -> Self
    where
        <I::Declaration as Reactor>::Config: 'static,
    {
        Self(|collection, parent, handle, name, config| {
            let config = config
                .downcast_ref()
                .context("child configuration type mismatch")?;
            collection.collect::<I>(Some((parent, handle)), name, config)
        })
    }
}
impl Collection {
    /// Resolves one component and visits its configured descendants.
    fn collect<I: Describe>(
        &mut self,
        parent: Option<(&TreeNode, &ChildHandle)>,
        name: &str,
        config: &<I::Declaration as Reactor>::Config,
    ) -> Result<()>
    where
        <I::Declaration as Reactor>::Config: 'static,
    {
        let path = parent.map_or_else(|| name.to_owned(), |(p, _)| format!("{}/{name}", p.path()));
        ensure!(
            !I::REQUIRES_CLOCK,
            "cannot generate initializer for {path} with #[clock]. Use hosted native execution or select an implementation without #[clock]"
        );
        ensure!(
            !self.ancestors.contains(&TypeId::of::<I>()),
            "recursive child at {path}"
        );
        self.ancestors.push(TypeId::of::<I>());
        let (plan, children) = plan::configured_plan::<I>(&path, config)?;
        let (contract, version) = self.identity.contract::<I>();
        let projection = crate::builder::authoring::project(
            &plan,
            contract,
            I::implementation_name(),
            schema_for::<I::Declaration>,
        )
        .map_err(anyhow::Error::msg)?;
        let component = projection
            .reactor
            .resolve_version(version, self.bounds, I::SENDERS)?;
        let wire = crate::topology::wiring::<I::Declaration>();
        let node = match parent {
            Some((parent, handle)) => {
                self.tree
                    .insert_child(parent, handle, component, wire, ())?
            }
            None => self.tree.insert(None, name, component, wire, ())?,
        };
        if let Some((module, facade)) = I::initializer_source() {
            self.bindings.insert(
                node.id().clone(),
                TargetBinding {
                    module,
                    facade,
                    state: I::implementation_name(),
                    config: if parent.is_none() {
                        root_config(config)
                    } else {
                        RootConfig::Child
                    },
                },
            );
        }
        for (
            key,
            plan::ChildConfig {
                config, metadata, ..
            },
        ) in children
        {
            (metadata.0)(
                self,
                &node,
                &projection.children[key],
                &plan.children()[key].path,
                config.as_ref(),
            )?;
        }
        self.ancestors.pop();
        Ok(())
    }
}

/// Installs configured components and their target initializer bindings.
pub(crate) fn install_metadata<I: Describe>(
    builder: &mut crate::TopologyBuilder,
    name: &str,
    config: &<I::Declaration as Reactor>::Config,
    bounds: DescriptorBounds,
    identity: crate::topology::Identity,
) -> Result<crate::topology::ComponentHandle<I>>
where
    <I::Declaration as Reactor>::Interface: InterfacePorts,
    <I::Declaration as Reactor>::Config: 'static,
{
    let mut collection = Collection {
        tree: ComponentTreeBuilder::default(),
        bindings: BTreeMap::new(),
        ancestors: Vec::new(),
        identity,
        bounds,
    };
    collection.collect::<I>(None, name, config)?;
    let selected = builder.install_tree::<I>(&collection.tree)?;
    builder.mode.bindings.extend(collection.bindings);
    Ok(selected)
}

/// Encodes unit, Boolean or integer configurations as target literals.
fn root_config(value: &dyn Any) -> RootConfig {
    if value.is::<()>() {
        return RootConfig::Literal("()".into());
    }
    if let Some(flag) = value.downcast_ref::<bool>() {
        return RootConfig::Literal(flag.to_string());
    }
    /// Preserve the integer type suffix in the generated configuration literal.
    macro_rules! scalar {
        ($($ty:ty),*) => {$(
            if let Some(number) = value.downcast_ref::<$ty>() {
                return RootConfig::Literal(format!("{number}{}", stringify!($ty)));
            }
        )*};
    }
    scalar!(u8, u16, u32, u64, u128, usize, i8, i16, i32, i64, i128, isize);
    RootConfig::Unsupported
}
