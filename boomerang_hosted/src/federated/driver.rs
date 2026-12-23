//! Aggregate scheduling decisions for a single RTI membership.

use super::{
    execution::Scheduled, guarded, tag_conversion::local_tag, FederateError, PreparedFederate,
    Session,
};
use boomerang_central_rti::compiled::{RtiReply, RtiRequest};
use boomerang_runtime::{error::ExecutionError, time::Tag};
use std::time::Duration;

/// All local schedulers participate in the same shutdown decision.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stop {
    /// Advance within retained grants.
    Running,
    /// A reaction requested shutdown.
    Requested,
    /// All local schedulers supplied their safe floors.
    Paused,
    /// Only work before this exclusive boundary can execute.
    Draining(#[doc = "RTI stop tag."] Tag),
}

/// Preserve every initialized Enclave's evidence, even after a sibling fails.
pub(super) fn run<P: PreparedFederate>(
    session: &mut Session<'_>,
    parts: P,
) -> Result<(), FederateError> {
    let init = guarded(|| {
        parts.initialize(session)?;
        session.routes.complete()?;
        if P::ENCLAVES.is_empty()
            || !session
                .factories
                .iter()
                .map(|(id, _)| *id)
                .eq(P::ENCLAVES.iter().copied())
        {
            return Err(FederateError::Protocol("incomplete member registration"));
        }
        for (_, factory) in std::mem::take(&mut session.factories) {
            factory(session)?;
        }
        Ok(())
    });
    let mut nodes = std::mem::take(&mut session.nodes);
    let mut result = init.and_then(|()| guarded(|| drive(session, &mut nodes)));
    for mut scheduled in nodes {
        let row = session
            .report
            .enclaves
            .entry(scheduled.node.application().enclave())
            .or_default();
        let cleanup = guarded(|| {
            scheduled.node.retain(row);
            drop(scheduled);
            Ok(())
        });
        row.cleanup_complete = cleanup.is_ok();
        result = result.and(cleanup);
    }
    result
}

/// One candidate, grant horizon and cumulative completion stream cover the whole member.
fn drive(session: &mut Session<'_>, nodes: &mut [Scheduled]) -> Result<(), FederateError> {
    session.ready()?;
    let mut stop = Stop::Running;
    let mut closed = session.inbound.is_empty();
    // None means no update yet. Some(None) means the RTI knows this member is idle.
    let mut published = None;
    loop {
        let paused = matches!(stop, Stop::Requested | Stop::Paused);
        let mut next = nodes.iter().filter_map(|node| node.next).min();
        if let Stop::Draining(cutoff) = stop {
            next = next.filter(|tag| *tag < cutoff);
            if next.is_none() && closed {
                for row in nodes {
                    row.node.seal()?;
                    super::execution::shutdown(session, row.node.application())?;
                }
                return Ok(());
            }
        }
        if !paused && Some(next) != published {
            session.publish(next)?;
            published = Some(next);
        }
        let authorized = next.filter(|tag| !paused && session.covers(*tag));
        let wait = authorized.and_then(|tag| {
            nodes
                .iter()
                .filter(|node| node.next == Some(tag))
                .map(|row| row.node.wait(tag))
                .max()
        });
        match session.receive(wait)? {
            Some(RtiReply::Grant { .. }) => continue,
            Some(RtiReply::Payload {
                route,
                tag,
                payload,
            }) => {
                let wire = tag;
                let tag = local_tag(tag)?;
                if closed || matches!(stop, Stop::Draining(cutoff) if tag >= cutoff) {
                    return Err(ExecutionError::Timing.into());
                }
                let &(owner, slot) = session
                    .inbound
                    .get(&route)
                    .ok_or(FederateError::Protocol("unexpected inbound route"))?;
                let target = &mut nodes[owner];
                session.admission(route, wire, None);
                let result = target.node.admit(slot, tag, &payload);
                session.admission(route, wire, Some(&result));
                result?;
                target.next = Some(target.next.map_or(tag, |next| next.min(tag)));
            }
            Some(RtiReply::PrepareStop) if matches!(stop, Stop::Running | Stop::Requested) => {
                let mut floor = Tag::ZERO;
                for row in nodes.iter_mut() {
                    floor = floor.max(row.node.safe_stop_tag()?);
                }
                session.pause(floor)?;
                published = None;
                stop = Stop::Paused;
            }
            Some(RtiReply::CommitStop { tag }) if stop == Stop::Paused => {
                let cutoff = local_tag(tag)?;
                session.report.stop_tag = Some(cutoff);
                for row in nodes.iter_mut() {
                    row.node.application().install_stop_tag(cutoff, false)?;
                }
                stop = Stop::Draining(cutoff);
            }
            Some(RtiReply::InputsClosed) if !closed && matches!(stop, Stop::Draining(_)) => {
                // Local sources can still publish while we drain admitted network inputs.
                closed = true;
            }
            Some(_) => return Err(FederateError::Protocol("unexpected execution reply")),
            None => {
                let tag = authorized.ok_or(ExecutionError::Timing)?;
                let delay = execute(session, nodes, tag)?;
                if let (Stop::Running, Some(delay)) = (stop, delay) {
                    let delay_nanos =
                        u64::try_from(delay.as_nanos()).map_err(|_| ExecutionError::Timing)?;
                    session.send(RtiRequest::RequestStop { delay_nanos })?;
                    tracing::debug!(target: "boomerang::coordination", event = "coordination.shutdown.requested",
                        coordination = session.identity.bytes().as_slice(), federate = session.member.as_u32(), delay_nanos);
                    stop = Stop::Requested;
                }
            }
        }
    }
}

/// Report completion after tag cleanup and admission of all local publications.
fn execute(
    session: &mut Session<'_>,
    nodes: &mut [Scheduled],
    tag: Tag,
) -> Result<Option<Duration>, FederateError> {
    let mut stop_delay = None;
    let mut needs_completion = false;
    // Registration follows local dependencies. A predecessor can enable a previously idle node.
    for row in nodes.iter_mut() {
        for &slot in &row.immediate {
            if let Some(actual) = row.node.receive_local(slot)? {
                if actual != tag {
                    return Err(ExecutionError::Timing.into());
                }
                row.next = Some(tag);
            }
        }
        if row.next != Some(tag) {
            continue;
        }
        let retired = row.node.execute(session, tag)?;
        row.next = retired.next;
        stop_delay = stop_delay.into_iter().chain(retired.stop_delay).min();
        needs_completion |= retired.needs_completion;
    }
    // Delayed feedback can target an Enclave that already ran at this tag.
    for &(owner, slot) in &session.delayed {
        let row = &mut nodes[owner];
        if let Some(destination) = row.node.receive_local(slot)? {
            if destination <= tag {
                return Err(ExecutionError::Timing.into());
            }
            row.next = Some(row.next.map_or(destination, |next| next.min(destination)));
        }
    }
    if needs_completion {
        session.complete(tag)?;
    }
    Ok(stop_delay)
}
