//! Resolve portable execution policies before the compiler builds same-tag precedence.
//!
//! Policy options name component instances and descriptor slots. Resolution maps those names
//! to logical reaction identities in the selected topology. Schedule analysis consumes these
//! stable identities. Image materialization later translates them into owner-issued dense keys.
//! Both phases consume the same policies; rendering performs no policy resolution.

use super::{PortableDeadlineMiss, PortableOptions};
use crate::compiler::{ApplicationTopology, ComponentInstanceId, ReactionId};
use crate::descriptor::ReactionSlotId;
use boomerang_runtime_types::image::{ReactionIndex, ReactionPolicyImage, StartDeadlineImage};
use std::collections::BTreeMap;

/// Selected descriptor reaction slots mapped to logical topology reactions.
pub(crate) type SelectedReactions = BTreeMap<(ComponentInstanceId, ReactionSlotId), ReactionId>;

/// Complete stable-identity policies for schedule analysis and image materialization.
pub(crate) type Policies = BTreeMap<ReactionId, Policy>;

/// One reaction's resolved execution choices, before dense keys exist.
#[derive(Default)]
pub(crate) struct Policy {
    /// Lower values execute first among otherwise eligible same-reactor reactions.
    pub priority: u32,
    /// Optional entry deadline, including its resolved alternative.
    pub deadline: Option<Deadline>,
}

/// Start threshold and replacement behavior for one invocation.
pub(crate) struct Deadline {
    /// Threshold relative to the logical tag's physical mapping.
    pub relative_nanos: u64,
    /// Validated behavior if entry occurs after that threshold.
    pub on_miss: Miss,
}

/// Stable-identity counterpart of the target-facing deadline response.
pub(crate) type Miss = boomerang_runtime_types::image::DeadlineMiss<ReactionId>;

impl Policy {
    /// Returns the possible replacement whose accesses belong to this invocation.
    pub fn handler(&self) -> Option<&ReactionId> {
        match &self.deadline.as_ref()?.on_miss {
            Miss::Handler(handler) => Some(handler),
            _ => None,
        }
    }

    /// Materializes this policy using the completed Enclave's reaction-key registry.
    pub fn image(&self, keys: &BTreeMap<&ReactionId, ReactionIndex>) -> ReactionPolicyImage {
        ReactionPolicyImage {
            priority: self.priority,
            deadline: self.deadline.as_ref().map(|deadline| StartDeadlineImage {
                relative_nanos: deadline.relative_nanos,
                on_miss: deadline.on_miss.map_handler(|handler| keys[handler]),
            }),
            deferred_operations: 0,
        }
    }
}

/// Resolves every override before schedule analysis and rejects unresolved alternatives.
pub(crate) fn resolve(
    topology: &ApplicationTopology,
    selected: &SelectedReactions,
    options: &PortableOptions,
) -> Result<Policies, &'static str> {
    options.validate()?;
    let mut policies = topology
        .reactions()
        .map(|(id, _)| (id.clone(), Policy::default()))
        .collect::<Policies>();
    for (identity, policy) in &options.reactions {
        let id = selected
            .get(identity)
            .ok_or("unknown portable reaction policy")?;
        let deadline = policy
            .deadline
            .as_ref()
            .map(|deadline| {
                let on_miss = match deadline
                    .on_miss
                    .as_ref()
                    .ok_or("unresolved deadline miss policy")?
                {
                    PortableDeadlineMiss::Skip => Miss::Skip,
                    PortableDeadlineMiss::Fault => Miss::Fault,
                    PortableDeadlineMiss::ExecuteLate if options.allow_execute_late => {
                        Miss::ExecuteLate
                    }
                    PortableDeadlineMiss::ExecuteLate => {
                        return Err("execute-late policy is prohibited")
                    }
                    PortableDeadlineMiss::Handler(slot) => {
                        let handler = selected
                            .get(&(identity.0.clone(), slot.clone()))
                            .ok_or("unknown deadline handler")?;
                        if handler == id
                            || topology.reaction(handler).unwrap().reactor()
                                != topology.reaction(id).unwrap().reactor()
                        {
                            return Err(
                                "deadline handler must be another reaction of the same reactor",
                            );
                        }
                        Miss::Handler(handler.clone())
                    }
                };
                Ok(Deadline {
                    relative_nanos: deadline.relative_nanos,
                    on_miss,
                })
            })
            .transpose()?;
        policies.insert(
            id.clone(),
            Policy {
                priority: policy.priority,
                deadline,
            },
        );
    }
    if policies
        .values()
        .filter_map(Policy::handler)
        .any(|handler| policies[handler].deadline.is_some())
    {
        return Err("deadline handler cannot declare another deadline");
    }
    Ok(policies)
}
