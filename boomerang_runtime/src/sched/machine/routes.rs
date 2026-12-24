//! Outgoing port fan-out and route shutdown for one Enclave's machine.
//!
//! Each helper inspects one route per bounded unit.
//! The machine's boundary retains publication tickets through destination acceptance.
//! Source payloads stay in canonical port rows during fan-out.
//! Shutdown traversals retain their cursors in the existing lifecycle state.
//! Reaction eligibility checks belong to `selection`; progress announcements belong to `boundary`.
use super::*;
use crate::sched::routes::{logical_tag, RoutePublicationKind};
use boomerang_runtime_types::image::RouteDirection;

/// Result of one bounded route drain check.
pub(super) enum DrainStatus {
    /// All required route checks passed.
    Complete,
    /// The scan has more endpoints to inspect.
    Progress,
    /// The scan needs further route progress.
    Blocked,
}

impl<S: SchedulerStorage, E: EffectPolicy> Machine<'_, S, E> {
    /// Checks one outbound endpoint before local trigger propagation.
    pub(super) fn step_publication(
        &mut self,
        port: PortIndex,
        mut keys: Keys<RouteIndex>,
    ) -> Result<Option<Handoff<E::Permits>>, ExecutionError> {
        let Some(route) = keys.next() else {
            self.phase =
                Phase::Propagate(None, self.prepared.image().enclave().port_triggers(port));
            return Ok(None);
        };
        self.phase = Phase::Publish(port, keys);
        let row = &self.image().enclave().routes()[route];
        if row.direction() != RouteDirection::Outbound || row.local_port() != port {
            return Ok(None);
        }
        let tag = if row.timing_domain() == TimingDomain::Logical {
            Some(logical_tag(
                self.current.ok_or(ExecutionError::Invocation)?,
                row.delay_nanos(),
            )?)
        } else {
            None
        };
        let ticket = RoutePublication {
            epoch: self.profile().epoch,
            sequence: self.next_sequence()?,
            route,
            kind: RoutePublicationKind::Payload { port, tag },
        };
        if let Some(slot) = self.applying_slot() {
            self.use_result_capacity(slot, false);
        }
        self.boundary.retain_publication(ticket);
        #[cfg(feature = "diagnostics")]
        if let Some(source) = self.current {
            self.record_selection(crate::diagnostics::Event::Route {
                sequence: ticket.sequence(),
                route,
                port,
                source,
                destination: tag,
            });
        }
        Ok(Some(Handoff::Publish(ticket)))
    }

    /// Advances outbound finality before settlement or terminal status.
    pub(super) fn step_final_routes<G: AdmissionGate>(
        &mut self,
        gate: &mut G,
        mut keys: Keys<RouteIndex>,
    ) -> Result<Option<Handoff<E::Permits>>, ExecutionError> {
        let Some(route) = keys.next() else {
            if self.lifecycle.delegated && !self.lifecycle.abort && self.failure.is_none() {
                self.lifecycle.stage =
                    ShutdownStage::RouteSettlement(self.image().enclave().routes().keys());
                return Ok(Some(Handoff::Continue));
            }
            self.lifecycle.state = if self.failure.is_some() {
                LifecycleState::Failed
            } else {
                LifecycleState::Stopped
            };
            self.lifecycle.stage = ShutdownStage::Done;
            return Ok(Some(Handoff::Continue));
        };
        self.lifecycle.stage = ShutdownStage::RouteFinality(keys);
        let row = &self.image().enclave().routes()[route];
        if self.lifecycle.abort
            || self.failure.is_some()
            || row.direction() != RouteDirection::Outbound
            || (!self.lifecycle.delegated && row.timing_domain() != TimingDomain::Logical)
        {
            return Ok(Some(Handoff::Continue));
        }
        let changed = gate.with(|state| {
            let row = &mut state.routes[route];
            if row.sent == crate::sched::routes::RouteProgress::Sealed {
                return false;
            }
            row.progress = crate::sched::routes::RouteProgress::Sealed;
            row.sent = row.progress;
            true
        });
        if !changed {
            return Ok(Some(Handoff::Continue));
        }
        let physical = row.timing_domain() == TimingDomain::Physical;
        let ticket = RoutePublication {
            epoch: self.profile().epoch,
            sequence: self.next_sequence()?,
            route,
            kind: if physical {
                RoutePublicationKind::Seal
            } else {
                RoutePublicationKind::Progress(crate::sched::routes::RouteProgress::Sealed)
            },
        };
        self.boundary.retain_publication(ticket);
        Ok(Some(Handoff::Publish(ticket)))
    }
    /// Checks one canonical route row per turn before publishing shutdown finality.
    pub(super) fn routes_drained_before_stop<G: AdmissionGate>(
        &mut self,
        gate: &mut G,
    ) -> DrainStatus {
        let stop = self.lifecycle.stop.expect("graceful drain has a boundary");
        let (complete, cursor) = gate.with(|state| {
            let revision = *state.revision;
            let mut keys = self
                .lifecycle
                .drain_routes
                .filter(|(_, observed)| *observed == revision)
                .map_or_else(|| self.image().enclave().routes().keys(), |(keys, _)| keys);
            let before = keys;
            let Some(route) = keys.next() else {
                return (DrainStatus::Complete, None);
            };
            let row = &self.image().enclave().routes()[route];
            let drained = row.direction() != RouteDirection::Inbound
                || row.timing_domain() != TimingDomain::Logical
                || match state.routes[route].progress {
                    crate::sched::routes::RouteProgress::Unknown => false,
                    crate::sched::routes::RouteProgress::Earliest(first) => first >= stop,
                    crate::sched::routes::RouteProgress::Sealed => true,
                };
            (
                if drained {
                    DrainStatus::Progress
                } else {
                    DrainStatus::Blocked
                },
                Some((if drained { keys } else { before }, revision)),
            )
        });
        self.lifecycle.drain_routes = cursor;
        complete
    }

    /// Checks inbound seals and outstanding admissions before closing the gate.
    pub(super) fn step_route_settlement<G: AdmissionGate>(
        &mut self,
        gate: &mut G,
        mut keys: Keys<RouteIndex>,
    ) -> Result<Option<Handoff<E::Permits>>, ExecutionError> {
        if self.lifecycle.abort || self.failure.is_some() {
            self.lifecycle.stage = ShutdownStage::Admissions(None);
            return Ok(Some(Handoff::Continue));
        }
        if let Some(route) = keys.next() {
            let sealed = gate.with(|state| {
                self.image().enclave().routes()[route].direction() != RouteDirection::Inbound
                    || state.routes[route].progress == crate::sched::routes::RouteProgress::Sealed
            });
            if sealed {
                self.lifecycle.stage = ShutdownStage::RouteSettlement(keys);
                return Ok(Some(Handoff::Continue));
            }
        } else {
            let (settled, payload) = gate.with(|state| {
                let payload = if let Some((_, slot)) = state.first_accepted() {
                    state.discard(slot)?
                } else {
                    None
                };
                let settled = *state.outstanding == 0;
                if settled {
                    *state.closed = true;
                }
                Ok::<_, ExecutionError>((settled, payload))
            })?;
            if let Some(payload) = payload {
                return Ok(Some(Handoff::Release(payload)));
            }
            if settled {
                self.lifecycle.state = LifecycleState::Stopped;
                self.lifecycle.stage = ShutdownStage::Done;
                return Ok(Some(Handoff::Continue));
            }
        }
        Ok(Some(Handoff::Pending(WaitSet {
            lifecycle: true,
            input: true,
            ..WaitSet::default()
        })))
    }
}
