//! Resolve playback requirements and reject physical influences during logical verification.
use crate::{DeliverySource, FeedbackPolicy, OnDifference, Recording};
use anyhow::{ensure, Result};
use boomerang_runtime::time::Tag;
use boomerang_runtime_types::image::{
    ActionImage, ActionTiming, ReactionImage, ReactionPolicyImage, TimingDomain,
};

/// Check the selected image after substitution and before any reactor initializes.
pub fn validate_schedule(
    actions: &[ActionImage],
    reactions: &[ReactionImage],
    policies: &[ReactionPolicyImage],
) -> Result<()> {
    ensure!(
        !actions.iter().any(|row| matches!(
            row.timing(),
            ActionTiming::Standard {
                domain: TimingDomain::Physical,
                ..
            }
        )),
        "logical replay cannot reproduce physical actions"
    );
    ensure!(
        !reactions.iter().any(ReactionImage::external_effect),
        "logical replay cannot reproduce external effects"
    );
    ensure!(
        policies.iter().all(|row| row.deadline.is_none()),
        "logical replay cannot reproduce deadlines"
    );
    Ok(())
}

/// Schedule requirements fixed before installing any replacement provider.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PlaybackMode {
    /// No playback restrictions.
    Off,
    /// Validate a logical schedule only when logical pacing is requested.
    Deliveries,
    /// Validate at compile time and require logical pacing.
    Guarded(Tag),
    /// Logical verification with a separate optional execution cutoff.
    Isolated,
}

impl PlaybackMode {
    /// Only the independent termination guard belongs to the recorder.
    pub fn guard(self) -> Option<Tag> {
        if let Self::Guarded(tag) = self {
            Some(tag)
        } else {
            None
        }
    }

    /// Validate logical execution before initialization.
    pub fn requires_logical(self) -> bool {
        matches!(self, Self::Guarded(_) | Self::Isolated)
    }
}

/// Effective feedback and explicit comparison choices for an isolated boundary.
pub fn verification_policy(
    feedback: Option<FeedbackPolicy>,
    action: Option<OnDifference>,
) -> (FeedbackPolicy, OnDifference) {
    (feedback.unwrap_or_default(), action.unwrap_or_default())
}

/// Deployment playback policy. The facade supplies the typed isolated setup.
#[derive(Default)]
pub enum PlaybackPlan<'a, V> {
    /// No substitutions or verification.
    #[default]
    Off,
    /// Supply complete recorded input streams.
    Deliveries(&'a dyn DeliverySource),
    /// Check a full application's termination without replacing any inputs.
    GuardOnly(Tag),
    /// Substitute deliveries and verify termination at an independent limit.
    Guarded(&'a dyn DeliverySource, Tag),
    /// Verify a whole-root boundary against its own reference.
    Isolated(&'a dyn DeliverySource, V),
}

impl<'a, V> PlaybackPlan<'a, V> {
    /// Attach one source before or after a guard.
    pub fn deliveries(self, source: &'a dyn DeliverySource) -> Result<Self> {
        source.check()?;
        match self {
            Self::Off => Ok(Self::Deliveries(source)),
            Self::GuardOnly(limit) => Ok(Self::Guarded(source, limit)),
            _ => anyhow::bail!("duplicate replay source"),
        }
    }

    /// Derive the application stop limit independently of the input source.
    pub fn guard(self, reference: &Recording) -> Result<Self> {
        let limit = || {
            reference
                .scenario_horizon()
                .map_or_else(|| reference.requested_boundary(), Ok)
        };
        match self {
            Self::Off => Ok(Self::GuardOnly(limit()?)),
            Self::Deliveries(source) => Ok(Self::Guarded(source, limit()?)),
            Self::Isolated(..) => anyhow::bail!("replay already selected a horizon"),
            _ => anyhow::bail!("duplicate verification limit"),
        }
    }

    /// Validate the final capture choice before installing providers.
    pub fn mode(&self, capturing: bool) -> Result<PlaybackMode> {
        match self {
            Self::GuardOnly(tag) | Self::Guarded(_, tag) => {
                ensure!(capturing, "termination verification requires capture");
                ensure!(
                    !self.source().is_some_and(DeliverySource::is_indexed),
                    "streaming input does not support termination verification"
                );
                Ok(PlaybackMode::Guarded(*tag))
            }
            Self::Off => Ok(PlaybackMode::Off),
            Self::Deliveries(_) => Ok(PlaybackMode::Deliveries),
            Self::Isolated(..) => Ok(PlaybackMode::Isolated),
        }
    }

    /// Select the provider source for every incoming edge.
    pub fn source(&self) -> Option<&'a dyn DeliverySource> {
        match self {
            Self::Off | Self::GuardOnly(_) => None,
            Self::Deliveries(source) | Self::Guarded(source, _) => Some(*source),
            Self::Isolated(reference, _) => Some(*reference),
        }
    }
}
