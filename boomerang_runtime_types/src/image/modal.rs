//! Pure modal declarations in compiled images.

use super::ModeIndex;

/// A mode transition declared by one compiled reaction image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModeEffectImage {
    /// Target mode in the Enclave image's typed mode domain.
    pub target: ModeIndex,
    /// Declared reset or history transition.
    pub transition: TransitionKind,
}

/// A mode transition's state-retention rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum TransitionKind {
    /// Enter the target mode with reset semantics.
    Reset,
    /// Enter the target mode with retained history.
    History,
}
