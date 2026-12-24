//! Borrowed route-dependency tables for one Enclave.
//!
//! The compiler identifies the local work that can produce or observe events at each route endpoint.
//! The runtime uses these tables for admission and progress accounting without traversing the compiler's dependency graph.
use super::*;

/// Compiler-derived dependencies for one route endpoint in an Enclave.
///
/// The row's [`RouteIndex`] selects the corresponding canonical [`RouteImage`] in that Enclave.
/// An outbound endpoint sends events from a local source port to its paired destination endpoint.
/// An inbound endpoint receives events at a local destination port from its paired source endpoint.
/// The paired endpoint belongs to another Enclave or the same Enclave for local feedback.
///
/// Each range selects entries from the matching backing slice in [`LocalRouteScheduleImage`].
/// Its offsets identify slice positions, not consecutive Enclave object keys.
/// For example, `reactions` selects stored reaction keys rather than a span of reaction identities.
/// Keys within each selected range are sorted and unique.
/// Copying this row copies only dependency coordinates and flags.
#[derive(Clone, Copy, Debug)]
pub struct RouteDependencyImage {
    /// Paired outbound endpoint in this Enclave for a logical inbound feedback route.
    /// The canonical pair has the same boundary identity and delay.
    /// `None` for physical routes, inputs from another Enclave, and outbound endpoints.
    pub local_source: Option<RouteIndex>,
    /// Range into [`LocalRouteScheduleImage::upstream`] naming local inbound endpoints that can influence this outbound endpoint.
    /// Logical outbound endpoints use this set for progress accounting. Other endpoints have an empty set.
    pub upstream: SliceRange<RouteIndex>,
    /// Whether graceful shutdown can invoke a reaction on a path to publication at this endpoint.
    /// Only logical outbound endpoints use this flag.
    pub shutdown: bool,
    /// Range into [`LocalRouteScheduleImage::actions`] naming actions that can activate reactions on an outbound publication path.
    /// Only logical outbound endpoints have action dependencies.
    pub actions: SliceRange<ActionIndex>,
    /// Range into [`LocalRouteScheduleImage::reactions`] naming local reaction dependencies.
    /// Logical inbound rows include port readers and their downstream consequences.
    /// Logical outbound rows include port writers and every reaction that can lead to a write.
    /// Physical endpoints have empty reaction ranges.
    pub reactions: SliceRange<ReactionIndex>,
    /// Range into [`LocalRouteScheduleImage::reactors`] naming local reactor dependencies.
    /// Inbound rows include the port owner and reactors affected by local activation or modal changes.
    /// Outbound rows have an empty reactor range.
    /// These keys select completion bounds for route admission and applicable inbound progress dependencies.
    pub reactors: SliceRange<ReactorIndex>,
}

/// Borrowed dependency rows and backing buffers for every route endpoint in one Enclave.
///
/// [`Self::routes`] contains one row per canonical endpoint, in [`EnclaveImageView::routes`] order.
/// Canonical [`RouteImage`] records supply local ports, directions, boundary identities, and timing.
/// These additional tables identify the local work used for admission and progress checks.
/// All stored keys refer to the same Enclave's canonical image.
///
/// Each row's ranges address the matching slices below.
/// Keys within each range are sorted and unique; different ranges can repeat the same key.
/// Only `routes` uses endpoint identities as table positions.
/// The other slices pack relationship sets, so their positions do not identify Enclave objects.
///
/// The lifetime `'a` bounds every borrowed row and backing buffer.
/// Copying or cloning this value copies references without copying rows, buffers, or payloads.
/// The tables contain no queues, payload storage, worker state, or transport state.
/// Construction and copying require no allocation.
///
/// [`LocalScheduleView::with_routes`] checks lengths, ranges, key bounds, ordering, uniqueness, and local feedback pairing.
/// The compiler remains responsible for complete dependency sets from the correct Enclave.
/// Validation does not recompute reachability or prove that independently supplied tables came from the same compiler output.
#[derive(Clone, Copy, Debug)]
pub struct LocalRouteScheduleImage<'a> {
    /// Backing slice for [`RouteDependencyImage::upstream`] ranges, containing local inbound endpoint keys.
    pub upstream: &'a [RouteIndex],
    /// One dependency row per canonical endpoint, indexed by Enclave-local [`RouteIndex`].
    pub routes: TinyMapRef<'a, RouteIndex, RouteDependencyImage>,
    /// Backing slice for [`RouteDependencyImage::actions`] ranges, containing local action keys.
    pub actions: &'a [ActionIndex],
    /// Backing slice for [`RouteDependencyImage::reactions`] ranges, containing local reaction keys.
    pub reactions: &'a [ReactionIndex],
    /// Backing slice for [`RouteDependencyImage::reactors`] ranges, containing local reactor keys.
    pub reactors: &'a [ReactorIndex],
}

impl LocalRouteScheduleImage<'_> {
    /// Empty tables for an Enclave with no canonical route endpoints.
    pub const EMPTY: Self = Self {
        upstream: &[],
        routes: TinyMapRef::from_slice(&[]),
        actions: &[],
        reactions: &[],
        reactors: &[],
    };

    /// Checks whether both route schedules borrow the same dependency slices.
    pub(super) fn same_backing(self, other: Self) -> bool {
        core::ptr::eq(self.routes.as_slice(), other.routes.as_slice())
            && core::ptr::eq(self.upstream, other.upstream)
            && core::ptr::eq(self.actions, other.actions)
            && core::ptr::eq(self.reactions, other.reactions)
            && core::ptr::eq(self.reactors, other.reactors)
    }
}
