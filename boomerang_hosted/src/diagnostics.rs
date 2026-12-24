//! Translate portable decisions into native fields. The subscriber owns retention and export.

use boomerang_runtime::diagnostics::Diagnostics;

/// Select a sink once per application or deployment. Share it across all Enclaves.
pub fn diagnostics() -> Diagnostics {
    #[cfg(feature = "diagnostics")]
    if tracing::enabled!(target:"boomerang::runtime",tracing::Level::ERROR)
        || tracing::enabled!(target:"boomerang::coordination",tracing::Level::DEBUG)
        || tracing::enabled!(target:"boomerang::reaction",tracing::Level::TRACE)
    {
        use std::sync::atomic::{AtomicU64, Ordering};
        static RUN: AtomicU64 = AtomicU64::new(1);
        return Diagnostics::new(RUN.fetch_add(1, Ordering::Relaxed), native::emit);
    }
    Diagnostics::default()
}

/// Keep the native tracing dependency outside the portable scheduler.
#[cfg(feature = "diagnostics")]
mod native {
    use boomerang_runtime::{
        diagnostics::{failure, Event},
        sched::{machine::Terminal, work::EventTarget},
        time::ExecutionEpoch,
    };

    /// Report the destination domain with its dense key.
    fn destination(target: EventTarget) -> (&'static str, u32) {
        match target {
            EventTarget::Action(key) => ("action", key.as_u32()),
            EventTarget::Port(key) => ("route", key.as_u32()),
            EventTarget::LocalPort(key) => ("port", key.as_u32()),
            EventTarget::Reaction { reaction, .. } => ("reaction", reaction.as_u32()),
        }
    }

    /// Use primitive fields only. Formatted values cause the bounded subscriber to reject the entire record.
    pub(super) fn emit(run: u64, enclave: &str, epoch: ExecutionEpoch, event: Event) {
        let epoch = epoch.0;
        macro_rules! record {
            ($level:ident,$($field:tt)*)=>{
                tracing::event!(target:"boomerang::runtime",tracing::Level::$level,run,enclave,epoch,$($field)*)
            }
        }
        match event {
            Event::Lifecycle(phase) => record!(INFO, event = phase),
            Event::Failure(reason) => record!(ERROR, event = "failure", reason),
            Event::Terminal(end) => {
                let outcome = match end {
                    Terminal::Graceful => "graceful",
                    Terminal::Idle => "idle",
                    Terminal::Aborted => "aborted",
                    Terminal::Failed(error) => failure(error),
                };
                record!(INFO, event = "stopped", outcome);
            }
            Event::Wait(wait, registration) => record!(
                DEBUG,
                event = "pending",
                armed =
                    registration == boomerang_runtime::execution::failure::WaitRegistration::Armed,
                input = wait.input,
                routes = wait.routes,
                capacity = wait.capacity,
                effects = wait.effects,
                lifecycle = wait.lifecycle,
                invocation = wait.active_invocation,
                release_ns = wait.physical_release.map(|s| s.elapsed.as_nanos())
            ),
            Event::Rejected { action, reason } => record!(
                WARN,
                event = "admission",
                origin = "physical",
                kind = "action",
                key = action.as_u32(),
                outcome = "rejected",
                reason
            ),
            Event::Admission {
                origin,
                target,
                tag,
                sequence,
                outcome,
            } => {
                let (kind, key) = destination(target);
                record!(
                    DEBUG,
                    event = "admission",
                    origin,
                    kind,
                    key,
                    sequence,
                    outcome,
                    tag_offset_ns = tag.offset().as_nanos(),
                    tag_microstep = tag.microstep()
                );
            }
            Event::Delivery {
                target,
                sequence,
                tag,
            } => {
                let (kind, key) = destination(target);
                record!(
                    DEBUG,
                    event = "delivery",
                    kind,
                    key,
                    sequence,
                    tag_offset_ns = tag.offset().as_nanos(),
                    tag_microstep = tag.microstep()
                );
            }
            Event::Invocation {
                sequence,
                reaction,
                tag,
                phase,
            } => {
                tracing::trace!(target:"boomerang::reaction",run,enclave,epoch,event=phase,sequence,reaction=reaction.as_u32(),tag_offset_ns=tag.offset().as_nanos(),tag_microstep=tag.microstep());
            }
            Event::Publication {
                sequence,
                port,
                tag,
            } => record!(
                DEBUG,
                event = "publication",
                sequence,
                port = port.as_u32(),
                tag_offset_ns = tag.offset().as_nanos(),
                tag_microstep = tag.microstep()
            ),
            Event::Route {
                sequence,
                route,
                port,
                source,
                destination,
            } => record!(
                DEBUG,
                event = "route",
                sequence,
                local_route = route.as_u32(),
                port = port.as_u32(),
                source_ns = source.offset().as_nanos(),
                source_microstep = source.microstep(),
                tag_offset_ns = destination.map(|t| t.offset().as_nanos()),
                tag_microstep = destination.map(|t| t.microstep())
            ),
        }
    }
}
