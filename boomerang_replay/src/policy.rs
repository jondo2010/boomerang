//! Reject influences that logical input playback cannot reconstruct.
use anyhow::{ensure, Result};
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
        "recording and replay cannot reproduce physical actions"
    );
    ensure!(
        !reactions.iter().any(ReactionImage::external_effect),
        "recording and replay cannot reproduce external effects"
    );
    ensure!(
        policies.iter().all(|row| row.deadline.is_none()),
        "recording and replay cannot reproduce deadlines"
    );
    Ok(())
}
