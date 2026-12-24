//! Checked views over immutable compiled runtime images.
use super::*;
use tinymap::{IndexSpan, Key, SliceRange, TinyMapRef};

/// Validated coordination tables and stable members without scheduler payload images.
///
/// Deployment compilation separately checks coherence with the authoritative federation.
/// This view checks the standalone artifact's identities, ranges, and typed references.
/// It owns the image descriptor while borrowing its backing tables and member names.
#[derive(Debug)]
pub struct RtiImageView<'a> {
    /// Immutable coordination projection whose internal references were checked.
    image: RtiImage<'a>,
    /// Canonical stable identities sharing the projection's Federate key domain.
    members: IdentityTable<'a, FederateIndex>,
}

impl<'a> RtiImageView<'a> {
    /// Validates a standalone coordination projection and its member identities.
    pub fn new(
        image: RtiImage<'a>,
        members: IdentityTable<'a, FederateIndex>,
    ) -> Result<Self, ImageValidationError<'a>> {
        validate_rti_identity_table("coordination.rti.member_identities", "federate", members)?;
        validate_rti_member_count(&image, members.len())?;
        validate_rti(&image)?;
        Ok(Self { image, members })
    }

    /// Returns the checked immutable coordination projection.
    #[must_use]
    pub const fn image(&self) -> &RtiImage<'a> {
        &self.image
    }

    /// Consumes the validated view and returns its immutable image descriptor.
    #[must_use]
    pub fn into_image(self) -> RtiImage<'a> {
        self.image
    }

    /// Returns the canonical dense member identity table.
    #[must_use]
    pub const fn members(&self) -> IdentityTable<'a, FederateIndex> {
        self.members
    }

    /// Resolves a member key to its stable Federate identity.
    #[must_use]
    pub fn member_identity(&self, member: FederateIndex) -> Option<FederateId<'a>> {
        self.members.get(member).map(|id| FederateId::new(id))
    }
}

/// A precise, allocation-free scheduler-image validation failure.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum ImageValidationError<'a> {
    /// A companion table does not cover its complete borrowed domain.
    #[error("{table} has {actual} rows; expected {expected}")]
    LocalTableLength {
        /// Companion table.
        table: &'static str,
        /// Required domain length.
        expected: usize,
        /// Supplied table length.
        actual: usize,
    },
    /// A local policy violates a structural constraint.
    #[error("invalid local policy {field} at row {index}")]
    InvalidLocalPolicy {
        /// Policy row, or zero for a capacity field.
        index: u32,
        /// Invalid field.
        field: &'static str,
    },
    /// A dense table exceeds its key domain.
    #[error("{table} exceeds its dense key domain")]
    TableTooLarge {
        /// Offending table.
        table: &'static str,
    },
    /// A dense reference is outside its target table.
    #[error("{table}[{index}].{field} references missing {target}[{referenced}]")]
    ReferenceOutOfBounds {
        /// Source table.
        table: &'static str,
        /// Source record index.
        index: u32,
        /// Source field.
        field: &'static str,
        /// Target table.
        target: &'static str,
        /// Invalid target index.
        referenced: u32,
    },
    /// A typed range exceeds its flattened target table.
    #[error("{table}[{index}].{field} range {start}+{len} exceeds {target}")]
    RangeOutOfBounds {
        /// Source table.
        table: &'static str,
        /// Source record index.
        index: u32,
        /// Source field.
        field: &'static str,
        /// Target flattened table.
        target: &'static str,
        /// Invalid range start.
        start: usize,
        /// Invalid range length.
        len: usize,
    },
    /// Canonical owner ranges overlap or move backwards.
    #[error("{table}[{index}].{field} starts at {start} before {previous_end}")]
    RangesNotMonotonic {
        /// Source table.
        table: &'static str,
        /// Source record index.
        index: u32,
        /// Source field.
        field: &'static str,
        /// Offending start.
        start: usize,
        /// End of the previous range.
        previous_end: usize,
    },
    /// Dependency entries are not in canonical order.
    #[error("{table}[{index}] is not sorted")]
    EntriesNotSorted {
        /// Flattened table.
        table: &'static str,
        /// Offending entry index.
        index: u32,
    },
    /// A dependency entry is repeated for one owner.
    #[error("{table}[{index}] duplicates its predecessor")]
    DuplicateEntry {
        /// Flattened table.
        table: &'static str,
        /// Offending entry index.
        index: u32,
    },
    /// A reactor, mode, or scope relationship disagrees.
    #[error("{table}[{index}].{field} has inconsistent ownership")]
    OwnershipMismatch {
        /// Source table.
        table: &'static str,
        /// Source record index.
        index: u32,
        /// Inconsistent relationship.
        field: &'static str,
    },
    /// A scope parent chain does not terminate at a root scope.
    #[error("scope parent cycle is reachable from scopes[{scope}]")]
    ScopeParentCycle {
        /// Dense scope whose parent chain contains a cycle.
        scope: u32,
    },
    /// A stable identity is empty, untrimmed, or contains controls.
    #[error("invalid {kind} identity at {index}: {id:?}")]
    InvalidStableId {
        /// Identity kind.
        kind: &'static str,
        /// Source record index.
        index: u32,
        /// Offending borrowed identity.
        id: &'a str,
    },
    /// Stable identities are not in lexical order.
    #[error("{kind} identity at {index} is not sorted: {id:?}")]
    StableIdsNotSorted {
        /// Identity kind.
        kind: &'static str,
        /// Source record index.
        index: u32,
        /// Offending borrowed identity.
        id: &'a str,
    },
    /// A stable identity duplicates its predecessor.
    #[error("duplicate {kind} identity at {index}: {id:?}")]
    DuplicateStableId {
        /// Identity kind.
        kind: &'static str,
        /// Source record index.
        index: u32,
        /// Offending borrowed identity.
        id: &'a str,
    },
    /// Reactor-bank metadata has an empty total or an out-of-range index.
    #[error("reactors[{reactor}] bank index {index} is outside total {total}")]
    InvalidBankInfo {
        /// Dense reactor index.
        reactor: u32,
        /// Invalid bank index.
        index: u32,
        /// Declared bank width.
        total: u32,
    },
    /// A dense storage slot reaches or exceeds its declared bound.
    #[error("{table}[{index}] {kind} slot {slot} exceeds bound {bound}")]
    StorageBoundExceeded {
        /// Source table.
        table: &'static str,
        /// Source record index.
        index: u32,
        /// Storage kind.
        kind: &'static str,
        /// Referenced slot.
        slot: u32,
        /// Exclusive bound.
        bound: u32,
    },
    /// A required implementation slot has the wrong binding kind.
    #[error("{table}[{index}].{field} has the wrong binding kind")]
    BindingKindMismatch {
        /// Source table.
        table: &'static str,
        /// Source record index.
        index: u32,
        /// Binding field.
        field: &'static str,
    },
    /// A binding is present for an executor-owned record or absent for a payload record.
    #[error("{table}[{index}].{field} has the wrong binding presence")]
    BindingPresenceMismatch {
        /// Source table.
        table: &'static str,
        /// Source record index.
        index: u32,
        /// Binding field.
        field: &'static str,
    },
    /// A scheduler-boundary route has no opposite-direction peer.
    #[error("boundary route '{boundary}' has no peer for its {direction:?} half")]
    UnpairedRoute {
        /// Stable boundary identity.
        boundary: &'a str,
        /// Direction of the existing route half.
        direction: RouteDirection,
    },
    /// A scheduler boundary has more than one route half in one direction.
    #[error("boundary route '{boundary}' has multiple {direction:?} halves")]
    DuplicateRouteHalf {
        /// Stable boundary identity.
        boundary: &'a str,
        /// Duplicated route direction.
        direction: RouteDirection,
    },
    /// Paired route halves disagree on scheduling semantics.
    #[error("boundary route '{boundary}' has mismatched {field}")]
    RoutePairMismatch {
        /// Stable boundary identity.
        boundary: &'a str,
        /// Scheduling field that differs between route halves.
        field: &'static str,
    },
}

/// A validated allocation-free view of one complete compiled deployment.
///
/// The view owns the aggregate descriptor and borrows the hierarchy's backing tables.
#[derive(Debug)]
pub struct CompiledDeploymentView<'a> {
    /// Complete validated deployment descriptor with borrowed backing tables.
    image: CompiledDeploymentImage<'a>,
}

impl<'a> CompiledDeploymentView<'a> {
    /// Consumes `image` and validates its complete immutable hierarchy.
    pub fn new(image: CompiledDeploymentImage<'a>) -> Result<Self, ImageValidationError<'a>> {
        validate_compiled_deployment(&image)?;
        Ok(Self { image })
    }

    /// Returns the dense Federate table.
    pub const fn federates(&self) -> TinyMapRef<'a, FederateIndex, FederateImage<'a>> {
        self.image.federates
    }

    /// Returns the complete Enclave table with its original deployment-wide keys.
    pub const fn enclaves(&self) -> TinyMapRef<'a, EnclaveIndex, EnclaveImage<'a>> {
        self.image.enclaves
    }

    /// Returns a validated Federate descriptor independent of this aggregate view.
    pub fn federate(&self, key: FederateIndex) -> FederateImageView<'a> {
        let federate = self.image.federates[key].clone();
        let enclaves = self
            .image
            .enclaves
            .as_slice()
            .get(
                federate.enclaves().start()
                    ..federate
                        .enclaves()
                        .checked_end()
                        .expect("compiled deployment ranges are validated"),
            )
            .expect("compiled deployment ranges are validated");
        FederateImageView { enclaves, federate }
    }

    /// Returns the backend-neutral federation structure.
    pub const fn federation(&self) -> &GlobalFederationImage<'a> {
        &self.image.federation
    }

    /// Returns the selected coordination projection.
    pub const fn coordination(&self) -> &CoordinationProjection<'a> {
        &self.image.coordination
    }
}

/// A validated Federate descriptor with borrowed raw Enclave descriptors.
///
/// The view owns its Federate descriptor and retains the original Enclave table's key domain.
/// It can outlive the deployment view that selected it; backing tables and identities stay borrowed.
/// Invalid generated metadata fails during const evaluation:
///
/// ```compile_fail,E0080
/// use boomerang_runtime_types::image::*;
/// use tinymap::IndexSpan;
///
/// static EMPTY: [EnclaveImage<'static>; 0] = [];
/// const INVALID: FederateImageView<'static> = match FederateImageView::new(
///     FederateImage::new(
///         FederateId::new("host"),
///         TargetId::new("target"),
///         RuntimeBackendId::new("runtime"),
///         IndexSpan::new(0, 1),
///     ),
///     &EMPTY,
/// ) {
///     Ok(view) => view,
///     Err(_) => panic!("invalid generated Federate image"),
/// };
/// ```
///
/// The proof retains the raw descriptor slice borrow and cannot escape it:
///
/// ```compile_fail,E0515
/// use boomerang_runtime_types::image::{EnclaveImage, FederateImage, FederateImageView};
///
/// fn escape<'a>(
///     federate: FederateImage<'a>,
///     enclave: EnclaveImage<'a>,
/// ) -> FederateImageView<'a> {
///     let enclaves = [enclave];
///     FederateImageView::new(federate, &enclaves).unwrap()
/// }
/// ```
#[derive(Debug)]
pub struct FederateImageView<'a> {
    /// Exact normalized descriptor slice for the Federate's deployment-wide span.
    enclaves: &'a [EnclaveImage<'a>],
    /// Validated Federate descriptor selected from the deployment table.
    federate: FederateImage<'a>,
}

impl<'a> FederateImageView<'a> {
    /// Validates a Federate descriptor against its borrowed raw Enclave descriptors.
    ///
    /// This const-capable constructor proves the Federate-local identities, canonical global
    /// Enclave span, slice cardinality, nested Enclave structure, and identity order.
    /// Deployment-wide ownership, federation routes, and backend coordination remain obligations
    /// of host compilation and the selected backend. The returned proof cannot outlive either the
    /// descriptor's identity data or the borrowed raw descriptor slice.
    pub const fn new(
        federate: FederateImage<'a>,
        enclaves: &'a [EnclaveImage<'a>],
    ) -> Result<Self, ImageValidationError<'a>> {
        match validate_federate_const(&federate, 0, "federate", "Enclave key domain", enclaves) {
            Ok(_) => Ok(Self { enclaves, federate }),
            Err(error) => Err(error),
        }
    }

    /// Returns the stable Federate identity.
    pub fn id(&self) -> FederateId<'a> {
        self.federate.id()
    }

    /// Returns the configured compilation target.
    pub fn target(&self) -> TargetId<'a> {
        self.federate.target()
    }

    /// Returns the configured runtime backend.
    pub fn runtime(&self) -> RuntimeBackendId<'a> {
        self.federate.runtime()
    }

    /// Returns the typed deployment-wide range of Enclaves owned by this Federate.
    pub const fn enclaves(&self) -> IndexSpan<EnclaveIndex> {
        self.federate.enclaves()
    }

    /// Iterates validated Enclave views in canonical identity order.
    pub fn enclave_views(&self) -> impl ExactSizeIterator<Item = EnclaveImageView<'a>> + 'a {
        let enclaves = self.enclaves;
        enclaves.iter().cloned().map(EnclaveImageView::validated)
    }

    /// Returns the checked immutable Federate descriptor.
    pub const fn descriptor(&self) -> &FederateImage<'a> {
        &self.federate
    }
}

/// A validated, allocation-free view of one Enclave image.
///
/// The view owns the lightweight descriptor, so a local descriptor binding need not outlive it;
/// the tables referenced by that descriptor still must:
///
/// ```
/// use boomerang_runtime_types::image::{EnclaveImage, EnclaveImageView};
///
/// fn retain_descriptor<'a>(image: EnclaveImage<'a>) -> EnclaveImageView<'a> {
///     let local_descriptor = image;
///     EnclaveImageView::new(local_descriptor).unwrap()
/// }
/// ```
#[derive(Debug)]
pub struct EnclaveImageView<'a> {
    /// Immutable descriptor whose backing tables remain borrowed.
    image: EnclaveImage<'a>,
}

/// Propagates validation errors during constant evaluation.
macro_rules! const_try {
    ($result:expr) => {
        match $result {
            Ok(value) => value,
            Err(error) => return Err(error),
        }
    };
}

/// Returns a validation error from the enclosing constant function.
macro_rules! const_fail {
    ($error:expr) => {
        return Err($error);
    };
}

impl<'a> EnclaveImageView<'a> {
    /// Consumes `image` and validates its borrowed backing tables without copying them.
    pub const fn new(image: EnclaveImage<'a>) -> Result<Self, ImageValidationError<'a>> {
        match validate_enclave_const(&image) {
            Ok(()) => Ok(Self { image }),
            Err(error) => Err(error),
        }
    }

    /// Wraps an Enclave image that already passed validation.
    fn validated(image: EnclaveImage<'a>) -> Self {
        Self { image }
    }
    /// Tests whether both descriptors reference the same immutable tables and identity.
    pub fn same_backing(&self, other: &EnclaveImageView<'_>) -> bool {
        let a = &self.image;
        let b = &other.image;
        a.enclave_id == b.enclave_id
            && core::ptr::eq(a.reactors.as_slice(), b.reactors.as_slice())
            && core::ptr::eq(a.actions.as_slice(), b.actions.as_slice())
            && core::ptr::eq(a.ports.as_slice(), b.ports.as_slice())
            && core::ptr::eq(a.reactions.as_slice(), b.reactions.as_slice())
            && core::ptr::eq(a.modes.as_slice(), b.modes.as_slice())
            && core::ptr::eq(a.scopes.as_slice(), b.scopes.as_slice())
            && core::ptr::eq(a.routes.as_slice(), b.routes.as_slice())
            && core::ptr::eq(
                a.required_bindings.as_slice(),
                b.required_bindings.as_slice(),
            )
            && core::ptr::eq(a.reaction_triggers, b.reaction_triggers)
            && core::ptr::eq(a.reaction_use_ports, b.reaction_use_ports)
            && core::ptr::eq(a.reaction_effect_ports, b.reaction_effect_ports)
            && core::ptr::eq(a.reaction_actions, b.reaction_actions)
            && core::ptr::eq(a.reaction_modes, b.reaction_modes)
            && core::ptr::eq(a.scope_descendants, b.scope_descendants)
            && core::ptr::eq(a.scope_logical_actions, b.scope_logical_actions)
            && core::ptr::eq(a.scope_timer_startups, b.scope_timer_startups)
            && core::ptr::eq(a.scope_reset_reactions, b.scope_reset_reactions)
            && core::ptr::eq(a.scope_startup_reactions, b.scope_startup_reactions)
            && core::ptr::eq(a.scope_shutdown_reactions, b.scope_shutdown_reactions)
            && core::ptr::eq(a.startup_actions, b.startup_actions)
            && core::ptr::eq(a.timer_startup_actions, b.timer_startup_actions)
            && core::ptr::eq(a.shutdown_reactions, b.shutdown_reactions)
            && core::ptr::eq(a.shutdown_actions, b.shutdown_actions)
            && core::ptr::eq(a.storage_bounds, b.storage_bounds)
    }

    /// Shallow-clones the validated descriptor without duplicating its backing records.
    pub fn reborrow(&self) -> Self {
        Self {
            image: self.image.clone(),
        }
    }

    /// Returns the stable Enclave identity.
    pub fn enclave_id(&self) -> EnclaveId<'a> {
        self.image.enclave_id
    }
    /// Returns the dense reactor table.
    pub const fn reactors(&self) -> TinyMapRef<'a, ReactorIndex, ReactorImage> {
        self.image.reactors
    }
    /// Returns the dense action table.
    pub const fn actions(&self) -> TinyMapRef<'a, ActionIndex, ActionImage> {
        self.image.actions
    }
    /// Returns the dense port table.
    pub const fn ports(&self) -> TinyMapRef<'a, PortIndex, PortImage> {
        self.image.ports
    }
    /// Returns the dense reaction table.
    pub const fn reactions(&self) -> TinyMapRef<'a, ReactionIndex, ReactionImage> {
        self.image.reactions
    }
    /// Returns the dense mode table.
    pub const fn modes(&self) -> TinyMapRef<'a, ModeIndex, ModeImage> {
        self.image.modes
    }
    /// Returns the dense scope table.
    pub const fn scopes(&self) -> TinyMapRef<'a, ScopeIndex, ScopeImage> {
        self.image.scopes
    }
    /// Returns the dense boundary-route table.
    pub const fn routes(&self) -> TinyMapRef<'a, RouteIndex, RouteImage<'a>> {
        self.image.routes
    }
    /// Returns the dense required-binding table.
    pub const fn required_bindings(
        &self,
    ) -> TinyMapRef<'a, BindingSlotIndex, RequiredBindingImage<'a>> {
        self.image.required_bindings
    }
    /// Resolves a route's stable boundary identity.
    pub fn route_boundary_id(&self, key: RouteIndex) -> BoundaryId<'a> {
        self.image.routes[key].boundary()
    }
    /// Resolves a required implementation binding's stable identity.
    pub fn required_binding_id(&self, key: BindingSlotIndex) -> BindingSlotId<'a> {
        self.image.required_bindings[key].id()
    }
    /// Returns the declared mutable-storage and workspace bounds.
    pub const fn storage_bounds(&self) -> &'a StorageBounds {
        self.image.storage_bounds
    }
    /// Returns an action's ordered leveled triggers.
    pub fn action_triggers(&self, key: ActionIndex) -> &'a [LevelReactionImage] {
        self.image.actions[key]
            .triggers()
            .get(self.image.reaction_triggers)
            .expect("image table ranges are validated")
    }
    /// Returns a port's ordered leveled triggers.
    pub fn port_triggers(&self, key: PortIndex) -> &'a [LevelReactionImage] {
        self.image.ports[key]
            .triggers()
            .get(self.image.reaction_triggers)
            .expect("image table ranges are validated")
    }
    /// Returns a reaction's ordered use ports.
    pub fn reaction_use_ports(&self, key: ReactionIndex) -> &'a [PortIndex] {
        self.image.reactions[key]
            .use_ports()
            .get(self.image.reaction_use_ports)
            .expect("image table ranges are validated")
    }
    /// Returns a reaction's ordered effect ports.
    pub fn reaction_effect_ports(&self, key: ReactionIndex) -> &'a [PortIndex] {
        self.image.reactions[key]
            .effect_ports()
            .get(self.image.reaction_effect_ports)
            .expect("image table ranges are validated")
    }
    /// Returns a reaction's ordered action references.
    pub fn reaction_actions(&self, key: ReactionIndex) -> &'a [ActionIndex] {
        self.image.reactions[key]
            .actions()
            .get(self.image.reaction_actions)
            .expect("image table ranges are validated")
    }
    /// Returns a reaction's enabled modes.
    pub fn reaction_modes(&self, key: ReactionIndex) -> &'a [ModeIndex] {
        self.image.reactions[key]
            .enabled_modes()
            .get(self.image.reaction_modes)
            .expect("image table ranges are validated")
    }
    /// Returns a scope's precomputed descendants.
    pub fn scope_descendants(&self, key: ScopeIndex) -> &'a [ScopeIndex] {
        self.image.scopes[key]
            .descendants()
            .get(self.image.scope_descendants)
            .expect("image table ranges are validated")
    }
    /// Returns a scope's precomputed logical actions.
    pub fn scope_logical_actions(&self, key: ScopeIndex) -> &'a [ActionIndex] {
        self.image.scopes[key]
            .logical_actions()
            .get(self.image.scope_logical_actions)
            .expect("image table ranges are validated")
    }
    /// Returns a scope's precomputed timer startups.
    pub fn scope_timer_startups(&self, key: ScopeIndex) -> &'a [TimerStartupImage] {
        self.image.scopes[key]
            .timer_startups()
            .get(self.image.scope_timer_startups)
            .expect("image table ranges are validated")
    }
    /// Returns a scope's precomputed reset reactions.
    pub fn scope_reset_reactions(&self, key: ScopeIndex) -> &'a [LevelReactionImage] {
        self.image.scopes[key]
            .reset_reactions()
            .get(self.image.scope_reset_reactions)
            .expect("image table ranges are validated")
    }
    /// Returns a scope's precomputed startup reactions.
    pub fn scope_startup_reactions(&self, key: ScopeIndex) -> &'a [LifecycleReactionImage] {
        self.image.scopes[key]
            .startup_reactions()
            .get(self.image.scope_startup_reactions)
            .expect("image table ranges are validated")
    }
    /// Returns a scope's precomputed shutdown reactions.
    pub fn scope_shutdown_reactions(&self, key: ScopeIndex) -> &'a [LifecycleReactionImage] {
        self.image.scopes[key]
            .shutdown_reactions()
            .get(self.image.scope_shutdown_reactions)
            .expect("image table ranges are validated")
    }
    /// Returns global startup action entries.
    pub const fn startup_actions(&self) -> &'a [TimerStartupImage] {
        self.image.startup_actions
    }
    /// Returns global timer startup entries.
    pub const fn timer_startup_actions(&self) -> &'a [TimerStartupImage] {
        self.image.timer_startup_actions
    }
    /// Returns global shutdown reaction entries.
    pub const fn shutdown_reactions(&self) -> &'a [LifecycleReactionImage] {
        self.image.shutdown_reactions
    }
    /// Returns unique actions populated before global shutdown reactions.
    pub const fn shutdown_actions(&self) -> &'a [ActionIndex] {
        self.image.shutdown_actions
    }
}

/// Deployment ownership, stable identity and RTI table validation.
mod deployment;
/// Constant validation of Federate and Enclave images.
mod local;
use deployment::*;
use local::*;
