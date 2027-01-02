//! Owned compiled-image storage and immutable Federate slice projections.
//!
//! [`OwnedCompiledDeployment`] is the host-owned result of
//! [`ResolvedDeployment::lower`](super::ResolvedDeployment::lower). It retains typed stable
//! identities where text is still needed and owns the dense tables and relationship slices that
//! define runtime behavior.
//!
//! The owned form supports two target-facing flows:
//!
//! ```text
//! OwnedCompiledDeployment::with_image()
//!     -> borrowed CompiledDeploymentImage
//!     -> CompiledDeploymentView validation or direct owned execution
//!
//! OwnedCompiledDeployment::federate_slice()
//!     -> boomerang_codegen Rust rendering
//!     -> static CompiledDeploymentImage
//!     -> runtime validation and execution
//! ```
//!
//! Borrowed image rows may reference temporary canonical strings for the duration of a callback.
//! These strings are ordinary Rust string storage, not a manually packed identity blob.
//!
//! State bindings retain initializer capabilities resolved during lowering.
//! Each initializer action retains its descriptor-local payload slot and image-owned [`ActionIndex`].
//! Declaration order controls the state factory's capability arguments.
//! Renderers must use these assignments without descriptor or action-row searches.
use super::{
    BindingSlotId, BoundaryId, ComponentInstance, ComponentInstanceId, FederateId,
    ImplementationId, OwnedCoordinationProjection, PortId, RuntimeBackendId, StableEnclaveId,
    StablePath, TargetTriple,
};
use crate::descriptor::{ActionSlotId, PortSlotId, ReactionSlotId, ReactorSlotId};
use boomerang_runtime_types::image::{
    self as runtime_image, ActionImage, ActionIndex, BindingKind, BindingSlotIndex, EnclaveImage,
    EnclaveImageView, EnclaveIndex, FederateImage, FederateIndex, ImageValidationError,
    LevelReactionImage, LifecycleReactionImage, ModeImage, ModeIndex, PortImage, PortIndex,
    ReactionImage, ReactionIndex, ReactorImage, ReactorIndex, RequiredBindingImage, RouteImage,
    RouteIndex, ScopeImage, ScopeIndex, StorageBounds, TimerStartupImage,
};
use tinymap::{HeapSealedTinyMap, HeapTinyMapBuilder, IndexSpan, TinyMapRef};

mod layout;
mod program;
pub use program::{LocalObservations, LocalProgram};

/// Canonical required payload binding identities for one Enclave.
#[derive(Debug, Eq, PartialEq)]
pub struct RequiredBindings {
    /// Stable typed binding requirements.
    pub(crate) entries: Box<[RequiredBinding]>,
}

impl RequiredBindings {
    /// Returns the binding assigned to an image-owned binding slot.
    pub fn get(&self, slot: BindingSlotIndex) -> Option<&RequiredBinding> {
        self.entries.get(tinymap::Key::index(&slot))
    }

    /// Iterates required bindings in canonical stable-identity order.
    pub fn iter(&self) -> impl Iterator<Item = &RequiredBinding> {
        self.entries.iter()
    }
}

/// Initializer capabilities resolved for one reactor instance.
#[derive(Debug, Eq, PartialEq)]
pub struct ResolvedInitializerCapabilities {
    /// Physical source name required from application configuration.
    pub source: Option<String>,
    /// Action capabilities in the initializer declaration's order.
    pub actions: Vec<ResolvedInitializerAction>,
    /// Whether this initializer owns manual-clock control.
    pub clock_control: bool,
    /// Exports an observer for the owning reactor instance.
    pub output_observer: bool,
}

/// One initializer action resolved to its image row and payload type export.
#[derive(Debug, Eq, PartialEq)]
pub struct ResolvedInitializerAction {
    /// Descriptor-local slot that supplies the action payload type export.
    pub slot: ActionSlotId,
    /// Image-owned dense action index for this component instance.
    pub index: ActionIndex,
}

/// One direct typed payload binding required by an Enclave image.
#[derive(Debug, Eq, PartialEq)]
pub enum RequiredBinding {
    /// Initializes and owns the state object for one reactor.
    State {
        /// Logical component instance receiving this binding.
        component: ComponentInstanceId,
        /// Selected implementation exporting this binding's symbol.
        implementation: ImplementationId,
        /// Implementation-local descriptor reactor slot.
        reactor: ReactorSlotId,
        /// Instance-specific initializer capabilities resolved during lowering.
        initializer: Option<ResolvedInitializerCapabilities>,
    },
    /// Invokes one user reaction implementation.
    Reaction {
        /// Logical component instance receiving this binding.
        component: ComponentInstanceId,
        /// Selected implementation exporting this binding's symbol.
        implementation: ImplementationId,
        /// Implementation-local descriptor reaction slot.
        reaction: ReactionSlotId,
    },
    /// Constructs one concrete port payload type.
    Port {
        /// Logical component instance receiving this binding.
        component: ComponentInstanceId,
        /// Selected implementation exporting this binding's symbol.
        implementation: ImplementationId,
        /// Implementation-local descriptor port slot.
        port: PortSlotId,
    },
    /// Constructs one concrete standard-action payload type.
    Action {
        /// Logical component instance receiving this binding.
        component: ComponentInstanceId,
        /// Selected implementation exporting this binding's symbol.
        implementation: ImplementationId,
        /// Implementation-local descriptor action slot.
        action: ActionSlotId,
    },
}

impl RequiredBinding {
    /// Returns the component instance that owns this binding.
    pub fn component(&self) -> &ComponentInstanceId {
        match self {
            Self::State { component, .. }
            | Self::Reaction { component, .. }
            | Self::Port { component, .. }
            | Self::Action { component, .. } => component,
        }
    }

    /// Returns the catalog identity that supplies this binding's exports.
    pub fn implementation(&self) -> &ImplementationId {
        match self {
            Self::State { implementation, .. }
            | Self::Reaction { implementation, .. }
            | Self::Port { implementation, .. }
            | Self::Action { implementation, .. } => implementation,
        }
    }

    /// Returns the runtime binding category.
    pub const fn kind(&self) -> BindingKind {
        match self {
            Self::State { .. } => BindingKind::StateInitializer,
            Self::Reaction { .. } => BindingKind::Reaction,
            Self::Port { .. } => BindingKind::Port,
            Self::Action { .. } => BindingKind::Action,
        }
    }

    /// Returns the implementation-local Rust symbol required for this binding.
    pub fn symbol(&self) -> String {
        match self {
            Self::State { reactor, .. } => {
                direct_binding_symbol(BindingKind::StateInitializer, reactor.path())
            }
            Self::Reaction { reaction, .. } => {
                direct_binding_symbol(BindingKind::Reaction, reaction.path())
            }
            Self::Port { port, .. } => direct_binding_symbol(BindingKind::Port, port.path()),
            Self::Action { action, .. } => {
                direct_binding_symbol(BindingKind::Action, action.path())
            }
        }
    }
}

/// Returns the canonical Rust symbol for one implementation-local descriptor slot.
pub fn direct_binding_symbol(kind: BindingKind, slot: &StablePath) -> String {
    use std::fmt::Write as _;

    let mut symbol = match kind {
        BindingKind::StateInitializer => String::from("state_"),
        BindingKind::Reaction => String::from("reaction_"),
        BindingKind::Port => String::from("port_"),
        BindingKind::Action => String::from("action_"),
    };
    for byte in slot.to_string().bytes() {
        if byte.is_ascii_alphanumeric() {
            symbol.push(char::from(byte));
        } else {
            write!(symbol, "_{byte:02x}").expect("writing into a String cannot fail");
        }
    }
    symbol
}

/// One typed callback argument after stable declaration references resolve to canonical domains.
/// Entries retain trigger, use, and effect declaration order across destination families.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallbackArgument {
    /// Borrow a connected canonical port value without cloning.
    Input(PortIndex),
    /// Stage a concrete same-tag port publication.
    Output(PortIndex),
    /// Borrow or schedule a standard action value.
    Action(ActionIndex),
    /// Read startup, shutdown, or timer presence at the invocation tag.
    Presence(ActionIndex),
    /// Stage the exact declared mode transition.
    Mode(boomerang_runtime_types::image::ModeEffectImage),
    /// The legacy declaration requires an unsupported lexical callback reference.
    Unsupported,
}

/// Host-owned parameter storage. Generated targets borrow equivalent static rows.
pub type CompiledParameter = boomerang_runtime_types::binding::CallbackParameter<
    Box<str>,
    Box<[(Box<str>, PortIndex)]>,
    crate::authoring::Access,
>;

/// One resolved signature in dense reaction order.
#[derive(Debug, Eq, PartialEq)]
pub struct CallbackLayout {
    /// State position in lexically sorted component path order.
    pub instance: usize,
    /// Slots in Rust signature order, with each bank represented by one slot.
    pub parameters: Box<[CompiledParameter]>,
    /// Total member slots needed by this callback's banks.
    pub members: usize,
}

/// An authored method and its instance-specific operands in the compiled enclave.
pub struct AuthoredCallback<'a> {
    /// Instance that owns this method.
    pub component: &'a ComponentInstanceId,
    /// Method ordinal in the configured declaration, independent of dense reaction order.
    pub position: usize,
    /// Method selected during lowering.
    pub method: &'a super::ReactionDeclaration,
    /// Dense operands in method parameter order.
    pub arguments: &'a [CallbackArgument],
    /// Validated logical arguments for hosted execution and Rust generation.
    pub layout: &'a CallbackLayout,
}

/// Heap-backed immutable scheduler image and callback lowering for one Enclave.
#[derive(Debug, Eq, PartialEq)]
pub struct OwnedEnclaveImage {
    /// Configured reactor declarations and resource bounds by component instance.
    pub(crate) declarations: std::collections::BTreeMap<
        ComponentInstanceId,
        (
            std::sync::Arc<super::ReactorDeclaration>,
            crate::DescriptorBounds,
        ),
    >,
    /// Stable Enclave identity.
    pub(crate) id: StableEnclaveId,
    /// Dense reactor rows.
    pub(crate) reactors: HeapSealedTinyMap<ReactorIndex, ReactorImage>,
    /// Dense action rows.
    pub(crate) actions: HeapSealedTinyMap<ActionIndex, ActionImage>,
    /// Dense port rows.
    pub(crate) ports: HeapSealedTinyMap<PortIndex, PortImage>,
    /// Dense reaction rows.
    pub(crate) reactions: HeapSealedTinyMap<ReactionIndex, ReactionImage>,
    /// Dense mode rows.
    pub(crate) modes: HeapSealedTinyMap<ModeIndex, ModeImage>,
    /// Dense execution scopes.
    pub(crate) scopes: HeapSealedTinyMap<ScopeIndex, ScopeImage>,
    /// Flattened trigger entries.
    pub(crate) reaction_triggers: Box<[LevelReactionImage]>,
    /// Flattened reaction use ports.
    pub(crate) reaction_use_ports: Box<[PortIndex]>,
    /// Flattened reaction effect ports.
    pub(crate) reaction_effect_ports: Box<[PortIndex]>,
    /// Flattened reaction actions.
    pub(crate) reaction_actions: Box<[ActionIndex]>,
    /// Flattened reaction modes.
    pub(crate) reaction_modes: Box<[ModeIndex]>,
    /// Flattened scope descendants.
    pub(crate) scope_descendants: Box<[ScopeIndex]>,
    /// Flattened scope logical actions.
    pub(crate) scope_logical_actions: Box<[ActionIndex]>,
    /// Flattened scope timer startups.
    pub(crate) scope_timer_startups: Box<[TimerStartupImage]>,
    /// Flattened scope reset reactions.
    pub(crate) scope_reset_reactions: Box<[LevelReactionImage]>,
    /// Flattened scope startup reactions.
    pub(crate) scope_startup_reactions: Box<[LifecycleReactionImage]>,
    /// Flattened scope shutdown reactions.
    pub(crate) scope_shutdown_reactions: Box<[LifecycleReactionImage]>,
    /// Global startup actions.
    pub(crate) startup_actions: Box<[TimerStartupImage]>,
    /// Global timer startup actions.
    pub(crate) timer_startup_actions: Box<[TimerStartupImage]>,
    /// Global shutdown reactions.
    pub(crate) shutdown_reactions: Box<[LifecycleReactionImage]>,
    /// Actions populated before shutdown.
    pub(crate) shutdown_actions: Box<[ActionIndex]>,
    /// Scheduler-boundary routes.
    pub(crate) routes: HeapSealedTinyMap<RouteIndex, OwnedRouteImage>,
    /// Dense runtime binding rows.
    pub(crate) binding_images: HeapSealedTinyMap<BindingSlotIndex, OwnedBindingImage>,
    /// Stable required binding descriptions.
    pub(crate) required_bindings: RequiredBindings,
    /// Mutable storage and workspace bounds.
    pub(crate) storage_bounds: StorageBounds,
    /// Declaration-ordered callback arguments over canonical target domains.
    pub(crate) callback_arguments: Vec<Vec<CallbackArgument>>,
    /// Reactor-local declaration positions in the same dense order as callback arguments.
    pub(crate) method_positions: Vec<u32>,
    /// Authored callbacks have a layout. Descriptor-only reactions retain raw operands.
    pub(crate) layouts: Vec<Option<CallbackLayout>>,
}

/// Host-owned route retaining a validated stable boundary identity.
pub type OwnedRouteImage = runtime_image::RouteRecord<BoundaryId>;

/// Host-owned canonical implementation-binding identity and its required kind.
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct OwnedBindingImage {
    /// Stable binding identity retained by host-owned storage.
    id: BindingSlotId<OwnedBindingSlotMarker>,
    /// Runtime implementation category required at the binding slot.
    kind: BindingKind,
}

/// Marker separating host-owned binding identities from borrowed runtime identities.
#[derive(Debug)]
struct OwnedBindingSlotMarker;

impl OwnedBindingImage {
    /// Creates a host-owned binding image row from its stable identity and kind.
    pub(crate) fn new(id: impl AsRef<str>, kind: BindingKind) -> Self {
        Self {
            id: BindingSlotId::new(id)
                .expect("binding image identities are built from canonical stable paths"),
            kind,
        }
    }

    /// Borrows the owned binding as a target-facing runtime image row.
    fn image<'a>(&self, id: &'a str) -> RequiredBindingImage<'a> {
        RequiredBindingImage::new(runtime_image::BindingSlotId::new(id), self.kind)
    }
}

impl OwnedEnclaveImage {
    /// Return the exact configured declarations used to lower this enclave.
    pub fn reactor_declarations(
        &self,
    ) -> impl Iterator<
        Item = (
            &ComponentInstanceId,
            &super::ReactorDeclaration,
            crate::DescriptorBounds,
        ),
    > {
        self.declarations
            .iter()
            .map(|(id, (decl, bounds))| (id, decl.as_ref(), *bounds))
    }
    /// Sort set-valued replacement journal destinations without changing callback argument order.
    fn normalize_portable_relationships(&mut self) {
        for reaction in self.reactions.as_ref().values() {
            let actions = reaction.actions();
            self.reaction_actions
                [actions.start() as usize..(actions.start() + actions.len()) as usize]
                .sort_unstable();
            let ports = reaction.effect_ports();
            self.reaction_effect_ports
                [ports.start() as usize..(ports.start() + ports.len()) as usize]
                .sort_unstable();
        }
    }

    /// Borrow a configured method by dense reaction key. Descriptor-only callbacks have no method.
    pub fn authored_callback(&self, key: ReactionIndex) -> Option<AuthoredCallback<'_>> {
        let row = self.reactions().get(key)?;
        let component = self.required_bindings().get(row.binding())?.component();
        let (declaration, _) = self.declarations.get(component)?;
        let position = TinyMapRef::from_slice(&self.method_positions)[key] as usize;
        Some(AuthoredCallback {
            component,
            position,
            layout: TinyMapRef::from_slice(&self.layouts).get(key)?.as_ref()?,
            method: declaration.reactions.get(position)?,
            arguments: TinyMapRef::from_slice(&self.callback_arguments).get(key)?,
        })
    }

    /// Borrow callback argument plans in canonical reaction order.
    pub fn callback_arguments(&self) -> &[Vec<CallbackArgument>] {
        &self.callback_arguments
    }

    /// Returns the stable Enclave identity.
    pub fn id(&self) -> &StableEnclaveId {
        &self.id
    }

    /// Returns the complete reactor table as a storage-erased reference.
    pub fn reactors(&self) -> TinyMapRef<'_, ReactorIndex, ReactorImage> {
        self.reactors.as_ref()
    }

    /// Returns the complete action table as a storage-erased reference.
    pub fn actions(&self) -> TinyMapRef<'_, ActionIndex, ActionImage> {
        self.actions.as_ref()
    }

    /// Returns the complete port table as a storage-erased reference.
    pub fn ports(&self) -> TinyMapRef<'_, PortIndex, PortImage> {
        self.ports.as_ref()
    }

    /// Returns the complete reaction table as a storage-erased reference.
    pub fn reactions(&self) -> TinyMapRef<'_, ReactionIndex, ReactionImage> {
        self.reactions.as_ref()
    }

    /// Returns the complete mode table as a storage-erased reference.
    pub fn modes(&self) -> TinyMapRef<'_, ModeIndex, ModeImage> {
        self.modes.as_ref()
    }

    /// Returns the complete scope table as a storage-erased reference.
    pub fn scopes(&self) -> TinyMapRef<'_, ScopeIndex, ScopeImage> {
        self.scopes.as_ref()
    }

    /// Returns the complete scheduler route table as a storage-erased reference.
    pub fn routes(&self) -> TinyMapRef<'_, RouteIndex, OwnedRouteImage> {
        self.routes.as_ref()
    }

    /// Returns the complete runtime binding table as a storage-erased reference.
    pub(crate) fn binding_images(&self) -> TinyMapRef<'_, BindingSlotIndex, OwnedBindingImage> {
        self.binding_images.as_ref()
    }

    /// Returns the required payload bindings.
    pub fn required_bindings(&self) -> &RequiredBindings {
        &self.required_bindings
    }

    /// Collect canonical boundary names in route order.
    fn route_identity_text(&self) -> Vec<String> {
        self.routes()
            .values()
            .map(|route| route.boundary_identity().to_canonical_string())
            .collect()
    }

    /// Build route rows that borrow the corresponding boundary names.
    fn route_images<'a>(
        &self,
        identities: &'a [String],
    ) -> HeapSealedTinyMap<RouteIndex, RouteImage<'a>> {
        let rows = self
            .routes()
            .values()
            .zip(identities)
            .map(|(route, boundary)| route.with_boundary(runtime_image::BoundaryId::new(boundary)));
        let mut builder = HeapTinyMapBuilder::heap();
        if let Err(error) = builder.try_extend_exact(rows) {
            unreachable!("rendered routes are bounded by the sealed route table: {error}");
        }
        builder.seal()
    }

    /// Collect stable slot paths in binding order.
    fn binding_identity_text(&self) -> Vec<String> {
        self.binding_images()
            .values()
            .map(|binding| binding.id.path().to_string())
            .collect()
    }

    /// Build required binding rows that borrow their slot paths.
    fn binding_rows<'a>(
        &self,
        identities: &'a [String],
    ) -> HeapSealedTinyMap<BindingSlotIndex, RequiredBindingImage<'a>> {
        let rows = self
            .binding_images()
            .values()
            .zip(identities)
            .map(|(binding, id)| binding.image(id));
        let mut builder = HeapTinyMapBuilder::heap();
        if let Err(error) = builder.try_extend_exact(rows) {
            unreachable!("rendered bindings are bounded by the sealed binding table: {error}");
        }
        builder.seal()
    }

    /// Combine borrowed route and binding rows with the owned scheduler tables.
    fn image_with_rows<'a>(
        &'a self,
        enclave_id: &'a str,
        routes: TinyMapRef<'a, RouteIndex, RouteImage<'a>>,
        bindings: TinyMapRef<'a, BindingSlotIndex, RequiredBindingImage<'a>>,
    ) -> EnclaveImage<'a> {
        EnclaveImage {
            enclave_id: runtime_image::EnclaveId::new(enclave_id),
            reactors: self.reactors.as_ref(),
            actions: self.actions.as_ref(),
            ports: self.ports.as_ref(),
            reactions: self.reactions.as_ref(),
            modes: self.modes.as_ref(),
            scopes: self.scopes.as_ref(),
            reaction_triggers: &self.reaction_triggers,
            reaction_use_ports: &self.reaction_use_ports,
            reaction_effect_ports: &self.reaction_effect_ports,
            reaction_actions: &self.reaction_actions,
            reaction_modes: &self.reaction_modes,
            scope_descendants: &self.scope_descendants,
            scope_logical_actions: &self.scope_logical_actions,
            scope_timer_startups: &self.scope_timer_startups,
            scope_reset_reactions: &self.scope_reset_reactions,
            scope_startup_reactions: &self.scope_startup_reactions,
            scope_shutdown_reactions: &self.scope_shutdown_reactions,
            startup_actions: &self.startup_actions,
            timer_startup_actions: &self.timer_startup_actions,
            shutdown_reactions: &self.shutdown_reactions,
            shutdown_actions: &self.shutdown_actions,
            routes,
            required_bindings: bindings,
            storage_bounds: &self.storage_bounds,
        }
    }

    /// Materializes the target-facing borrowed image during `f`.
    pub fn with_image<T>(&self, f: impl FnOnce(EnclaveImage<'_>) -> T) -> T {
        let enclave_id = self.id.to_canonical_string();
        let route_identities = self.route_identity_text();
        let routes = self.route_images(&route_identities);
        let binding_identities = self.binding_identity_text();
        let bindings = self.binding_rows(&binding_identities);
        f(self.image_with_rows(&enclave_id, routes.as_ref(), bindings.as_ref()))
    }

    /// Validates and exposes the borrowed scheduler image view during `f`.
    pub fn with_view<T>(
        &self,
        f: impl FnOnce(EnclaveImageView<'_>) -> T,
    ) -> Result<T, CompiledDeploymentValidationError> {
        self.with_image(|image| {
            EnclaveImageView::new(image)
                .map(f)
                .map_err(CompiledDeploymentValidationError::from_image)
        })
    }

    /// Returns this Enclave's declared storage bounds without materializing image rows.
    pub const fn storage_bounds(&self) -> &StorageBounds {
        &self.storage_bounds
    }
}

/// Heap-backed immutable image for one Federate.
#[derive(Debug, Eq, PartialEq)]
pub struct OwnedFederateImage {
    /// Stable Federate identity.
    pub(crate) id: FederateId,
    /// Selected compilation target.
    pub(crate) target: TargetTriple,
    /// Selected runtime backend.
    pub(crate) runtime: RuntimeBackendId,
    /// Deployment-wide span of canonically ordered owned Enclaves.
    pub(crate) enclaves: IndexSpan<EnclaveIndex>,
}

impl OwnedFederateImage {
    /// Returns the stable Federate identity.
    pub fn id(&self) -> &FederateId {
        &self.id
    }

    /// Returns the selected compilation target.
    pub fn target(&self) -> &TargetTriple {
        &self.target
    }

    /// Returns the selected runtime backend.
    pub fn runtime(&self) -> &RuntimeBackendId {
        &self.runtime
    }

    /// Returns the deployment-wide span of owned Enclaves.
    pub const fn enclaves(&self) -> IndexSpan<EnclaveIndex> {
        self.enclaves
    }
}

/// Resolved contract at one cross-Federate boundary endpoint.
///
/// Retain typed source identities for coordination hashing without the original topology.
#[derive(Debug, Eq, PartialEq)]
pub struct BoundaryEndpointContract {
    /// Stable boundary identity shared by its source and target endpoint records.
    pub boundary: BoundaryId,
    /// Logical port at this boundary endpoint.
    pub endpoint: PortId,
    /// Owning component identity and required contract, independent of implementation selection.
    pub component: ComponentInstance,
}

/// Backend-neutral global federation structure in stable identities.
#[derive(Debug, Eq, PartialEq)]
pub struct GlobalFederationImage {
    /// Federates in canonical identity order.
    pub(crate) members: Box<[FederateId]>,
    /// Canonical cross-Federate routes retained independently of any backend projection.
    pub(crate) edges: Box<[super::federation::FederationEdge]>,
    /// Endpoint contracts in canonical edge order, with source before target for each edge.
    pub(crate) boundary_contracts: Box<[BoundaryEndpointContract]>,
}

impl GlobalFederationImage {
    /// Returns canonical federation members.
    pub fn members(&self) -> &[FederateId] {
        &self.members
    }

    /// Returns canonical cross-Federate edges, including parallel routes.
    pub fn edges(&self) -> &[super::federation::FederationEdge] {
        &self.edges
    }

    /// Returns source and target contracts in canonical edge order for coordination hashing.
    pub fn boundary_contracts(&self) -> &[BoundaryEndpointContract] {
        &self.boundary_contracts
    }
}

/// Validated, immutable, heap-backed result of deployment lowering.
///
/// Construction validates the complete runtime image hierarchy before returning this owner.
/// Private fields and immutable projections preserve that result. Backends must consume this
/// validated result without repeating root image validation.
#[derive(Debug, Eq, PartialEq)]
pub struct OwnedCompiledDeployment {
    /// Backend-neutral global federation structure.
    federation: GlobalFederationImage,
    /// Complete compiled Federate table keyed by deployment-wide dense identity.
    federates: HeapSealedTinyMap<FederateIndex, OwnedFederateImage>,
    /// Complete compiled Enclave table keyed by deployment-wide dense identity.
    enclaves: HeapSealedTinyMap<EnclaveIndex, OwnedEnclaveImage>,
    /// Selected coordination projection.
    coordination: OwnedCoordinationProjection,
}

/// A borrowed host-side projection for one deployment-wide Federate.
#[derive(Debug)]
pub struct FederateSlice<'a> {
    /// Deployment-wide dense identity of the selected Federate.
    federate: FederateIndex,
    /// Host-owned metadata for the selected Federate.
    image: &'a OwnedFederateImage,
    /// Borrowed deployment table segment owned by the selected Federate.
    enclaves: &'a [OwnedEnclaveImage],
}

/// A failure while projecting one Federate from an owned compiled deployment.
#[derive(Debug, Eq, PartialEq, thiserror::Error)]
pub enum FederateSliceError {
    /// The requested dense Federate key is outside the complete deployment image.
    #[error("compiled Federate {federate:?} does not exist")]
    FederateNotFound {
        /// Requested deployment-wide Federate identity.
        federate: FederateIndex,
    },
    /// Root-format slice metadata exceeds the runtime image's representable domain.
    #[error(transparent)]
    ImageValidation(
        /// Runtime-image validation failure.
        #[from]
        ImageValidationError<'static>,
    ),
}

impl FederateSlice<'_> {
    /// Returns the selected deployment-wide Federate index.
    #[must_use]
    pub const fn federate(&self) -> FederateIndex {
        self.federate
    }

    /// Returns the selected Federate's stable identity.
    #[must_use]
    pub fn id(&self) -> &FederateId {
        &self.image.id
    }

    /// Returns the selected Federate's target triple.
    #[must_use]
    pub fn target(&self) -> &TargetTriple {
        &self.image.target
    }

    /// Returns the selected Federate's runtime backend identity.
    #[must_use]
    pub fn runtime(&self) -> &RuntimeBackendId {
        &self.image.runtime
    }

    /// Returns the selected Federate's deployment-global Enclave range.
    #[must_use]
    pub const fn enclave_range(&self) -> IndexSpan<boomerang_runtime_types::image::EnclaveIndex> {
        self.image.enclaves
    }

    /// Returns selected Enclave images in canonical identity order.
    #[must_use]
    pub fn enclaves(&self) -> &[OwnedEnclaveImage] {
        self.enclaves
    }
}

/// An owned validation failure for a host-backed compiled deployment.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("invalid compiled deployment image: {message}")]
pub struct CompiledDeploymentValidationError {
    /// Runtime image validation detail copied out of temporary aggregate storage.
    message: Box<str>,
}

impl CompiledDeploymentValidationError {
    /// Preserve the validation message after the borrowed image expires.
    fn from_image(error: ImageValidationError<'_>) -> Self {
        Self {
            message: error.to_string().into_boxed_str(),
        }
    }
}

impl OwnedCompiledDeployment {
    /// Normalize journal destination sets for replacement execution after ordinary canonical lowering.
    /// Declaration-ordered typed callback plans remain unchanged. Legacy compilation does not call this operation.
    pub fn prepare_portable(&mut self) {
        for enclave in self.enclaves.as_mut().values_mut() {
            enclave.normalize_portable_relationships();
        }
    }

    /// Validates the complete hierarchy before publishing its immutable owner.
    pub(super) fn new(
        federation: GlobalFederationImage,
        federates: HeapSealedTinyMap<FederateIndex, OwnedFederateImage>,
        enclaves: HeapSealedTinyMap<EnclaveIndex, OwnedEnclaveImage>,
        coordination: OwnedCoordinationProjection,
    ) -> Result<Self, CompiledDeploymentValidationError> {
        let compiled = Self {
            federation,
            federates,
            enclaves,
            coordination,
        };
        compiled.validate()?;
        Ok(compiled)
    }

    /// Returns the backend-neutral federation structure.
    pub fn federation(&self) -> &GlobalFederationImage {
        &self.federation
    }

    /// Returns the complete Federate table in canonical dense-key order.
    pub fn federates(&self) -> TinyMapRef<'_, FederateIndex, OwnedFederateImage> {
        self.federates.as_ref()
    }

    /// Consume the deployment when placement selects exactly one enclave.
    pub(crate) fn into_single_enclave(self) -> Option<OwnedEnclaveImage> {
        let mut rows = self.enclaves.into_values();
        (rows.len() == 1).then(|| rows.next().unwrap())
    }

    /// Returns the complete Enclave table in canonical dense-key order.
    pub fn enclaves(&self) -> TinyMapRef<'_, EnclaveIndex, OwnedEnclaveImage> {
        self.enclaves.as_ref()
    }

    /// Returns the selected coordination projection.
    pub fn with_coordination<T>(
        &self,
        f: impl FnOnce(boomerang_runtime_types::image::CoordinationProjection<'_>) -> T,
    ) -> T {
        self.coordination.with_image(f)
    }

    /// Borrows one Federate and its Enclaves as an immutable deployment-slice projection.
    ///
    /// The selected [`FederateImage`] retains its complete-root Enclave range so generated
    /// launchers preserve deployment-wide [`boomerang_runtime_types::image::EnclaveIndex`] values.
    pub fn federate_slice(
        &self,
        federate: FederateIndex,
    ) -> Result<FederateSlice<'_>, FederateSliceError> {
        let candidate = self
            .federates
            .as_ref()
            .get(federate)
            .ok_or(FederateSliceError::FederateNotFound { federate })?;

        let enclaves = self.enclaves.as_ref().get_span(candidate.enclaves).ok_or(
            ImageValidationError::OwnershipMismatch {
                table: "federates",
                index: federate.as_u32(),
                field: "enclaves",
            },
        )?;
        Ok(FederateSlice {
            federate,
            image: candidate,
            enclaves: enclaves.values(),
        })
    }

    /// Materializes the complete target-facing deployment image during `f`.
    ///
    /// The callback keeps temporary borrowed identity and image rows alive without
    /// requiring a self-referential owned cache.
    pub fn with_image<T>(
        &self,
        f: impl FnOnce(boomerang_runtime_types::image::CompiledDeploymentImage<'_>) -> T,
    ) -> T {
        let owned_enclaves = self.enclaves.as_ref().values().collect::<Vec<_>>();
        let enclave_ids = owned_enclaves
            .iter()
            .map(|enclave| enclave.id.to_canonical_string())
            .collect::<Vec<_>>();
        let route_identities = owned_enclaves
            .iter()
            .map(|enclave| enclave.route_identity_text())
            .collect::<Vec<_>>();
        let route_rows = owned_enclaves
            .iter()
            .zip(&route_identities)
            .map(|(enclave, identities)| enclave.route_images(identities))
            .collect::<Vec<_>>();
        let binding_identities = owned_enclaves
            .iter()
            .map(|enclave| enclave.binding_identity_text())
            .collect::<Vec<_>>();
        let binding_rows = owned_enclaves
            .iter()
            .zip(&binding_identities)
            .map(|(enclave, identities)| enclave.binding_rows(identities))
            .collect::<Vec<_>>();
        let enclaves = owned_enclaves
            .iter()
            .zip(&route_rows)
            .zip(&binding_rows)
            .zip(&enclave_ids)
            .map(|(((enclave, routes), bindings), id)| {
                enclave.image_with_rows(id, routes.as_ref(), bindings.as_ref())
            })
            .collect::<Vec<_>>();
        let federates = self
            .federates
            .as_ref()
            .values()
            .map(|federate| {
                FederateImage::new(
                    runtime_image::FederateId::new(federate.id.as_str()),
                    runtime_image::TargetId::new(federate.target.as_str()),
                    runtime_image::RuntimeBackendId::new(federate.runtime.as_str()),
                    federate.enclaves,
                )
            })
            .collect::<Vec<_>>();
        let invalid_federate = FederateIndex::new(u32::MAX);
        let federate_index = |id: &FederateId| {
            self.federates
                .as_ref()
                .iter()
                .find_map(|(index, federate)| (federate.id == *id).then_some(index))
                .unwrap_or(invalid_federate)
        };
        let members = self
            .federation
            .members
            .iter()
            .map(federate_index)
            .collect::<Vec<_>>();
        let edge_ids = self
            .federation
            .edges
            .iter()
            .map(|edge| edge.id().to_canonical_string())
            .collect::<Vec<_>>();
        let edges = self
            .federation
            .edges
            .iter()
            .zip(&edge_ids)
            .map(|(edge, boundary)| {
                boomerang_runtime_types::image::FederationEdgeImage::new(
                    runtime_image::BoundaryId::new(boundary),
                    federate_index(edge.source()),
                    federate_index(edge.target()),
                    edge.delay().as_nanos(),
                )
            })
            .collect::<Vec<_>>();

        self.coordination.with_image(|coordination| {
            f(boomerang_runtime_types::image::CompiledDeploymentImage {
                federation: runtime_image::GlobalFederationImage::new(&members, &edges),
                federates: TinyMapRef::from_slice(&federates),
                enclaves: TinyMapRef::from_slice(&enclaves),
                coordination,
            })
        })
    }

    /// Explicitly revalidates the complete target-facing deployment hierarchy.
    ///
    /// Construction already performs this check. Backends do not need to repeat it.
    pub fn validate(&self) -> Result<(), CompiledDeploymentValidationError> {
        self.with_image(|image| {
            boomerang_runtime_types::image::CompiledDeploymentView::new(image)
                .map(|_| ())
                .map_err(CompiledDeploymentValidationError::from_image)
        })
    }
}

#[cfg(test)]
mod tests;
