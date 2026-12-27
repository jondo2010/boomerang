//! Validation that precedes local scheduler construction and application initialization.
//!
//! A checked local schedule view combines compiled topology with neutral scheduling policy companions.
//! [`Prepared::new`](crate::execution::setup::Prepared::new) checks its required binding kinds against a temporary [`BindingRegistry`] borrow.
//! It also rejects incompatible pacing, physical-mapping declarations, deadline policies, and deferred-effect selection.
//! The returned [`Prepared`] retains the image view and [`ExecutionProfile`], not the registry or application state.
//!
//! Concrete resource validation finishes in [`crate::sched::machine::Machine::new`].
//! That constructor checks the selected effect policy and actual scheduler storage against the prepared declarations.
//! Complete state tables require the compiled domain dimensions; event and command resources require sufficient capacity.
//! No constructor in this module invokes payload initialization or reaction callbacks.
//!
//! The `physical_mapping` option asserts that the platform supplies the execution's logical-to-physical mapping.
//! This module receives no clock mapping object to inspect.
//! The driver and timing layer later validate actual samples against the selected execution epoch.
//!
//! The image describes reactor instances, reaction triggers, port and action domains, and modal scope relationships.
//! Local policy companions add priorities, deadlines, and bounded capacities without copying that topology.
//! Preparation checks the compiled model and binding declarations; it does not discover graph reachability or construct reactor objects.

use crate::{error::SetupError, time::ExecutionEpoch};
use boomerang_runtime_types::image::*;

#[cfg(test)]
mod test;

/// The profile's ordinary physical-pacing selection.
///
/// Logical pacing permits fast-forward execution for eligible logical callbacks.
/// It does not remove the physical release contract of a declared external-effect callback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pacing {
    /// Advance without native pacing.
    Logical,
    /// Wait for native physical release.
    Native,
}

/// Declarations that select the execution timeline, pacing, and timing permissions.
///
/// Preparation checks policy compatibility; machine construction separately checks concrete storage and effect resources.
/// The profile does not carry a clock or prove a platform mapping by itself.
#[derive(Clone, Copy, Debug)]
pub struct ExecutionProfile {
    /// Timeline shared by handles and clock samples.
    pub epoch: ExecutionEpoch,
    /// Logical or native pacing.
    pub pacing: Pacing,
    /// The platform asserts a valid mapping from logical offsets to this execution's physical clock.
    pub physical_mapping: bool,
    /// Explicit permission for execute-late deadlines.
    pub allow_execute_late: bool,
}

/// A read-only binding-kind lookup used during preparation.
///
/// `boomerang_codegen` implements this trait on each generated application `Definition`.
/// [`ApplicationDefinition::REGISTRY`](crate::execution::application::ApplicationDefinition::REGISTRY) exposes that metadata before callback bindings exist.
/// Handwritten consumers and tests can also implement this trait over borrowed metadata.
///
/// The checked image declares each required slot and kind.
/// This query confirms their presence without initializing application state or invoking callbacks.
pub trait BindingRegistry {
    /// Return the exact acceptance event required by the deployment for this callback.
    fn required_commitment(&self, _slot: BindingSlotIndex) -> Option<CommitmentPoint> {
        None
    }

    /// Returns payload-type evidence and the paired endpoint before initialization.
    fn route(&self, _route: RouteIndex) -> Option<crate::sched::routes::RouteBinding<'_>> {
        None
    }
    /// Returns the callback kind at a declared slot.
    fn kind(&self, slot: BindingSlotIndex) -> Option<BindingKind>;
}

/// A checked image and compatible execution profile, ready for concrete machine resources.
///
/// The image borrow outlives the machine; the registry borrow ends when preparation returns.
/// This value proves declaration checks, while [`crate::sched::machine::Machine::new`] completes concrete resource validation.
pub struct Prepared<'i> {
    /// Validated descriptor and local scheduling policies.
    pub(crate) image: LocalScheduleView<'i>,
    /// Validated pacing, clock mapping, and execution permissions.
    pub(crate) profile: ExecutionProfile,
}

impl<'i> Prepared<'i> {
    /// Checks binding kinds and selected local policy before application initialization.
    ///
    /// `deferred` declares whether the caller selected deferred-operation support for this execution.
    /// The constructor checks that selection against the image; the concrete effect policy is validated later by machine construction.
    /// It retains neither the registry borrow nor any application state.
    pub fn new(
        image: LocalScheduleView<'i>,
        profile: ExecutionProfile,
        bindings: &impl BindingRegistry,
        deferred: bool,
    ) -> Result<Self, SetupError<'i>> {
        for (route, row) in image.enclave().routes().iter() {
            if image.route_schedule().is_none()
                || !bindings
                    .route(route)
                    .is_some_and(|binding| binding.matches(row))
            {
                return Err(SetupError::Route { route });
            }
            if row.timing_domain() == TimingDomain::Physical && !profile.physical_mapping {
                return Err(SetupError::Timing);
            }
        }
        for (slot, required) in image.enclave().required_bindings().iter() {
            if bindings.kind(slot) != Some(required.kind()) {
                return Err(SetupError::Binding { slot });
            }
        }
        for (reaction, policy) in image.local().reactions.iter() {
            let row = &image.enclave().reactions()[reaction];
            let slot = row.binding();
            if bindings
                .required_commitment(slot)
                .is_some_and(|required| row.commitment() != Some(required))
            {
                return Err(SetupError::Binding { slot });
            }
            if image
                .enclave()
                .reaction_actions(reaction)
                .windows(2)
                .any(|pair| pair[0] >= pair[1])
                || image
                    .enclave()
                    .reaction_effect_ports(reaction)
                    .windows(2)
                    .any(|pair| pair[0] >= pair[1])
            {
                return Err(SetupError::Policy { reaction });
            }

            if policy.deadline.is_some() && !profile.physical_mapping {
                return Err(SetupError::Timing);
            }
            if matches!(
                policy.deadline,
                Some(StartDeadlineImage {
                    on_miss: DeadlineMissImage::ExecuteLate,
                    ..
                })
            ) && !profile.allow_execute_late
            {
                return Err(SetupError::Policy { reaction });
            }
            if policy.deferred_operations > 0 && !deferred {
                return Err(SetupError::Unsupported {
                    capability: "deferred effects",
                });
            }
            if policy.deferred_operations > 0 && row.commitment().is_none() {
                return Err(SetupError::Policy { reaction });
            }
        }
        if !deferred && image.local().capacities.deferred_operations > 0 {
            return Err(SetupError::Unsupported {
                capability: "deferred storage",
            });
        }
        if image
            .enclave()
            .reactions()
            .values()
            .any(|r| r.external_effect())
            && !profile.physical_mapping
        {
            return Err(SetupError::Timing);
        }
        if profile.pacing == Pacing::Native && !profile.physical_mapping {
            return Err(SetupError::Timing);
        }
        for (_, action) in image.enclave().actions().iter() {
            if matches!(
                action.timing(),
                ActionTiming::Timer {
                    period_nanos: Some(0)
                }
            ) {
                return Err(SetupError::Timing);
            }
        }
        Ok(Self { image, profile })
    }
    /// Checks declared storage dimensions against the prepared image.
    ///
    /// Complete reactor, action, mode, scope, and reaction domains require exact lengths.
    /// Event, command, and admission declarations require at least the image's capacity.
    /// Machine construction also inspects the actual domain views and initial event, command, and payload state.
    pub fn check_storage(&self, shape: crate::storage::StorageShape) -> Result<(), SetupError<'i>> {
        let e = self.image.enclave();
        let c = self.image.local().capacities;
        for (name, actual, expected) in [
            ("reactors", shape.reactors, e.reactors().len()),
            ("actions", shape.actions, e.actions().len()),
            ("modes", shape.modes, e.modes().len()),
            ("scopes", shape.scopes, e.scopes().len()),
            ("reactions", shape.reactions, e.reactions().len()),
        ] {
            if actual != expected {
                return Err(SetupError::Capacity { resource: name });
            }
        }
        for (name, actual, required) in [
            ("events", shape.events, c.events),
            (
                "active_invocations",
                shape.active_invocations,
                c.active_invocations,
            ),
            ("commands", shape.commands, c.commands_per_invocation),
            ("admissions", shape.admissions, c.admissions),
        ] {
            if actual < required as usize {
                return Err(SetupError::Capacity { resource: name });
            }
        }
        Ok(())
    }
    /// Returns the validated local image.
    pub fn image(&self) -> &LocalScheduleView<'i> {
        &self.image
    }
    /// Returns the validated execution options.
    pub fn profile(&self) -> ExecutionProfile {
        self.profile
    }
}
