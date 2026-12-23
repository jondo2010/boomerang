//! Structural reactor ownership and deployment membership.

use super::BankMember;
use crate::compiler::{ComponentInstanceId, ModeId, PlacementGroupId, ReactorId, StableEnclaveId};

/// Structural reactor declaration using stable identities.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Reactor {
    /// Stable reactor identity.
    pub(super) id: ReactorId,
    /// Owning component identity.
    pub(super) component: ComponentInstanceId,
    /// Optional parent reactor identity.
    pub(super) parent: Option<ReactorId>,
    /// Optional structural bank membership.
    pub(super) bank: Option<BankMember>,
    /// Optional enclosing mode owned by the structural parent reactor.
    pub(super) scope_mode: Option<ModeId>,
}

/// Placement supplied separately by callers with an existing deployment.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReactorPlacement {
    /// Enclave that executes the reactor.
    pub(super) enclave: StableEnclaveId,
    /// Optional group that constrains reactor placement.
    pub(super) placement_group: Option<PlacementGroupId>,
}
impl ReactorPlacement {
    /// Containing Enclave.
    pub fn enclave(&self) -> &StableEnclaveId {
        &self.enclave
    }
    /// Group used to assign this reactor to a Federate.
    pub fn placement_group(&self) -> Option<&PlacementGroupId> {
        self.placement_group.as_ref()
    }
}

impl Reactor {
    /// Declare a logical reactor without selecting its deployment.
    pub fn new(
        id: ReactorId,
        component: ComponentInstanceId,
        parent: Option<ReactorId>,
        bank: Option<BankMember>,
        scope_mode: Option<ModeId>,
    ) -> Self {
        Self {
            id,
            component,
            parent,
            bank,
            scope_mode,
        }
    }
    /// Pair a declaration with explicit placement for existing low-level callers.
    pub fn placed(
        id: ReactorId,
        component: ComponentInstanceId,
        parent: Option<ReactorId>,
        bank: Option<BankMember>,
        enclave: StableEnclaveId,
        placement_group: Option<PlacementGroupId>,
        scope_mode: Option<ModeId>,
    ) -> (Self, ReactorPlacement) {
        (
            Self::new(id, component, parent, bank, scope_mode),
            ReactorPlacement {
                enclave,
                placement_group,
            },
        )
    }

    /// Returns the stable reactor identity.
    pub fn id(&self) -> &ReactorId {
        &self.id
    }

    /// Returns the owning component identity.
    pub fn component(&self) -> &ComponentInstanceId {
        &self.component
    }

    /// Returns the optional structural parent identity.
    pub fn parent(&self) -> Option<&ReactorId> {
        self.parent.as_ref()
    }

    /// Returns the optional structural bank membership.
    pub fn bank(&self) -> Option<BankMember> {
        self.bank
    }

    /// Returns the optional enclosing parent-mode identity.
    pub fn scope_mode(&self) -> Option<&ModeId> {
        self.scope_mode.as_ref()
    }
}
