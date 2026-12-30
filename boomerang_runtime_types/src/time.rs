//! Logical time shared by reactor declarations and scheduler invocations.
use core::{fmt::Display, time::Duration};
use thiserror::Error;

/// An unrepresentable logical-time operation.
///
/// Tag arithmetic returns this error before an event can enter the executable queue.
/// Callers translate it into their timing or admission failure contract.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum ArithmeticError {
    /// A finite duration exceeds its representation.
    #[error("duration overflow")]
    Duration,
    /// A microstep has no successor.
    #[error("microstep overflow")]
    Microstep,
}

/// An executable logical instant, ordered by elapsed offset and then microstep.
///
/// The machine stamps events and invocation tickets with this value.
/// Multiple zero-delay steps at one offset remain distinct without advancing physical time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Tag {
    /// Finite elapsed duration from the execution timeline origin.
    offset: Duration,
    /// Ordered logical step within the same elapsed duration.
    microstep: u64,
}

impl Tag {
    /// The first executable tag.
    pub const ZERO: Self = Self::new(Duration::ZERO, 0);
    /// Constructs a finite tag.
    pub const fn new(offset: Duration, microstep: u64) -> Self {
        Self { offset, microstep }
    }

    /// Returns the logical offset.
    pub const fn offset(self) -> Duration {
        self.offset
    }

    /// Returns the microstep.
    pub const fn microstep(self) -> u64 {
        self.microstep
    }

    /// Adds a scheduling delay with checked arithmetic.
    ///
    /// Zero delay advances one microstep at the same offset.
    /// Positive delay advances the offset and resets the microstep to zero.
    /// An unrepresentable result returns an arithmetic error instead of wrapping event order.
    pub fn checked_delay(self, delay: Duration) -> Result<Self, ArithmeticError> {
        if delay.is_zero() {
            Ok(Self::new(
                self.offset,
                self.microstep
                    .checked_add(1)
                    .ok_or(ArithmeticError::Microstep)?,
            ))
        } else {
            Ok(Self::new(
                self.offset
                    .checked_add(delay)
                    .ok_or(ArithmeticError::Duration)?,
                0,
            ))
        }
    }

    /// Preserves this tag if it already follows the completed tag.
    ///
    /// Otherwise, returns the completed tag's checked microstep successor.
    /// Native admission uses this operation to preserve assignment order without moving an already-later capture backward.
    pub fn checked_after(self, completed: Self) -> Result<Self, ArithmeticError> {
        if self > completed {
            Ok(self)
        } else {
            completed.checked_delay(Duration::ZERO)
        }
    }

    /// Finds a representable stop boundary strictly after the current tag.
    ///
    /// A maximum microstep advances the offset by one nanosecond and resets the microstep.
    /// The ordinary microstep successor applies otherwise; exhaustion returns an arithmetic error.
    pub fn shutdown_successor(self) -> Result<Self, ArithmeticError> {
        if self.microstep == u64::MAX {
            self.checked_delay(Duration::from_nanos(1))
        } else {
            self.checked_delay(Duration::ZERO)
        }
    }
}

impl Display for Tag {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{:?}+{}", self.offset, self.microstep)
    }
}
