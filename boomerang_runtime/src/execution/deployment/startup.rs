//! Startup milestones and selected route-pair validation before authored state construction.

use crate::{error::SetupError, sched::routes::RouteBinding};
use boomerang_runtime_types::image::{LocalScheduleView, RouteIndex};
use tinymap::TinyMapRef;

/// Cumulative startup evidence for one local Enclave; later cleanup does not erase a milestone.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum MemberStartup {
    /// The platform has not reported prepared bounded resources.
    Unprepared,
    /// The platform reported prepared bounded resources before successful authored initialization.
    Prepared,
    /// Authored initialization succeeded after the preparation barrier.
    Ready,
}

/// Local Federate startup progress; failure never reverses a completed release.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Startup {
    /// The adapter has not completed its launch attempts.
    Launching,
    /// Launch attempts finished; at least one member lacks readiness or startup failed.
    AwaitingReadiness,
    /// Every member reported readiness before any failure.
    Released,
}

/// One selected local schedule and its complete typed domain of optional route bindings.
///
/// Both platform adapters build these views before they initialize authored application state.
/// Each route row identifies the concrete peer image and payload compatibility through its binding.
pub struct SelectedEnclave<'a> {
    /// Checked schedule for one selected deployment member.
    pub image: LocalScheduleView<'a>,
    /// One optional binding per local route key, in the schedule's complete route domain.
    pub routes: TinyMapRef<'a, RouteIndex, Option<RouteBinding<'a>>>,
}

/// Validates unique selected identities and exactly one compatible opposite endpoint per local route.
///
/// `selected` contains every Enclave in the local deployment, including members without routes.
/// Its bindings must refer to the actual selected peer image, not an equivalent image from another deployment.
/// Startup-only scans reuse canonical route descriptors and checked payload-type evidence.
pub fn validate_local_routes(selected: &[SelectedEnclave<'_>]) -> Result<(), SetupError<'static>> {
    for (position, local) in selected.iter().enumerate() {
        if selected[..position]
            .iter()
            .any(|peer| peer.image.enclave().enclave_id() == local.image.enclave().enclave_id())
        {
            return Err(SetupError::AdmissionIdentity);
        }
        if local.routes.len() != local.image.enclave().routes().len() {
            return Err(SetupError::Capacity {
                resource: "route binding domain",
            });
        }
        for (route, endpoint) in local.image.enclave().routes().iter() {
            let Some(binding) = local.routes[route]
                .as_ref()
                .filter(|binding| binding.matches(endpoint))
            else {
                return Err(SetupError::Route { route });
            };
            let peers = selected
                .iter()
                .filter(|peer| binding.matches_selected_peer(peer.image.enclave()))
                .flat_map(|peer| peer.image.enclave().routes().values())
                .filter(|peer| {
                    peer.boundary() == endpoint.boundary()
                        && peer.direction() != endpoint.direction()
                        && peer.timing_domain() == endpoint.timing_domain()
                        && peer.delay_nanos() == endpoint.delay_nanos()
                })
                .count();
            if peers != 1 {
                return Err(SetupError::Route { route });
            }
        }
    }
    Ok(())
}
