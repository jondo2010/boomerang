//! Convert between scheduler tags and portable wire tags.

use boomerang_federated::WireTag;
use boomerang_runtime::{error::ExecutionError, time::Tag};
use core::time::Duration;

/// A Duration's largest nanosecond count fits in a signed 128-bit offset.
pub(super) fn wire_tag(tag: Tag) -> WireTag {
    WireTag::finite(tag.offset().as_nanos() as i128, tag.microstep())
}

/// Reject sentinels, negative offsets and times outside the scheduler domain.
pub(super) fn local_tag(tag: WireTag) -> Result<Tag, ExecutionError> {
    let WireTag::Finite {
        offset_ns,
        microstep,
    } = tag
    else {
        return Err(ExecutionError::Timing);
    };
    let seconds =
        u64::try_from(offset_ns.div_euclid(1_000_000_000)).map_err(|_| ExecutionError::Timing)?;
    Ok(Tag::new(
        Duration::new(seconds, offset_ns.rem_euclid(1_000_000_000) as u32),
        microstep,
    ))
}
