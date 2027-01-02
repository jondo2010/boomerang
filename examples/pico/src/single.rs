//! RP2350 placement of the complete application on the core0 executor.
#![deny(clippy::missing_docs_in_private_items)]

use crate::{generated, sink_state, source_state, Parts, PROFILE};
use boomerang_embassy::{EmbassyClock, EmbassySignal};
use boomerang_runtime::{error::ExecutionError, sched::machine::Terminal};
use embassy_rp::{peripherals::PIN_14, Peri};
use embassy_time::Instant;

/// Compiled owner selected by the single-core resource manifest.
pub(super) type Application = generated::GeneratedApplication<EmbassyClock, EmbassySignal>;

/// Initializes and runs both reactors on the core0 executor.
pub(super) async fn run(
    parts: Parts,
    origin: Instant,
    pin: Peri<'static, PIN_14>,
) -> Result<(), ExecutionError> {
    let mut application = parts.source.execution_resources.initialize(
        EmbassyClock::with_origin(PROFILE.epoch, origin),
        EmbassySignal::new(),
        |initialization| {
            parts.source.binding_resources.try_initialize(
                initialization,
                generated::StateFactories {
                    state_source: |()| Ok(source_state()),
                    state_sink: move |()| Ok(sink_state(pin)),
                },
            )
        },
    )?;
    match boomerang_embassy::run(&mut application).await? {
        Terminal::Graceful => Ok(()),
        Terminal::Failed(error) => Err(error),
        _ => Err(ExecutionError::Invocation),
    }
}
