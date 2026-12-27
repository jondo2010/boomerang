//! External operation results shared by reaction bindings and the scheduler.

/// Outcome of a direct external operation performed by a reaction.
/// Report the actual outcome even if the reaction cannot submit its remaining commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirectOutcome {
    /// The driver confirmed the event that its contract defines as success.
    Committed,
    /// No external change occurred. The application accepts this as a successful no-op.
    Unchanged,
    /// The operation failed before it made a commitment.
    Failed,
    /// The operation can have changed external state, but the result is uncertain.
    Unknown,
}

/// Output report for one invocation, independent of command acceptance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputOutcome {
    /// An ordinary reaction returned without a device operation.
    NotReported,
    /// An unsupervised callback returned. This makes no claim about device acceptance.
    Unsupervised,
    /// An external reaction reported the result of its operation.
    Direct(DirectOutcome),
    /// A driver submitted a reserved operation. Its handle supplies the final outcome.
    #[cfg(feature = "deferred-effects")]
    Pending,
}
impl From<()> for OutputOutcome {
    fn from(_: ()) -> Self {
        Self::NotReported
    }
}
impl From<DirectOutcome> for OutputOutcome {
    fn from(value: DirectOutcome) -> Self {
        Self::Direct(value)
    }
}
impl OutputOutcome {
    /// Returns true if the report requires a submitted operation.
    pub const fn is_pending(self) -> bool {
        match self {
            Self::NotReported | Self::Unsupervised | Self::Direct(_) => false,
            #[cfg(feature = "deferred-effects")]
            Self::Pending => true,
        }
    }
}
