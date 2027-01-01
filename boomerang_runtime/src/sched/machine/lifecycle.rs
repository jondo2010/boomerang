//! Track logical tag boundaries, cancellation and driver release.

use super::*;

impl<'i, S: SchedulerStorage, E: EffectPolicy> Machine<'i, S, E> {
    /// Imports failure and writes a bounded turn into the driver's handoff slot.
    pub(crate) fn advance_handoff_with_signal<
        G: AdmissionGate,
        R: RetainedResults<E::Permits>,
        F: crate::execution::failure::FailureSignal,
    >(
        &mut self,
        gate: &mut G,
        signal: &F,
        output: &mut StepOutput<E::Permits>,
        typed: &mut R,
    ) -> Result<u32, ExecutionError> {
        if let Some(error) = signal.failure() {
            self.fail(error);
        }
        let result = self
            .advance_into(gate, output, typed)
            .and_then(|remaining| {
                if R::VERIFY {
                    self.verify_dispatch(output, typed)?;
                }
                Ok(remaining)
            });
        if let Err(error) = result {
            // An invalid route publication can populate the slot before validation fails.
            output.0 = None;
            self.fail(error);
        }
        if let Some(error) = self.failure {
            if signal.failure().is_none() {
                signal.latch(error);
            }
        }
        result
    }

    /// Hold the ticket until the binding verifies all immediate predecessors.
    /// Both drivers receive tickets here, outside the admission gate.
    fn verify_dispatch(
        &mut self,
        output: &mut StepOutput<E::Permits>,
        typed: &mut impl RetainedResults<E::Permits>,
    ) -> Result<(), ExecutionError> {
        let Some(Handoff::Invoke { slot, .. }) = &output.0 else {
            return Ok(());
        };
        let active = self.storage.invocation_values()[*slot].active.unwrap();
        let point = Verification::BeforeDispatch(active.reaction, self.invocation_tag());
        let decision = typed.verify(point);
        if matches!(decision, Ok(core::ops::ControlFlow::Continue(()))) {
            return Ok(());
        }
        let Handoff::Invoke { slot, permits } = output.take() else {
            unreachable!()
        };
        // Keep the original error if permit cleanup also fails.
        if let Err(error) = decision {
            self.fail(error);
        }
        let canceled = self.cancel_invocation(self.export_ticket(slot, permits));
        let _ = decision?;
        canceled?;
        self.request_stop(StopRequest::Abort)?;
        output.emit(Handoff::Continue);
        Ok(())
    }

    /// Stop at acceptance before a fused publication can select more work.
    #[inline]
    pub(super) fn observe_accepted<R: RetainedResults<E::Permits>>(
        &mut self,
        typed: &mut R,
        event: Accepted,
    ) -> Result<(), ExecutionError> {
        if R::VERIFY && self.failure.is_some() {
            return Ok(());
        }
        typed.accepted(event, self)?;
        if R::VERIFY && typed.verify(Verification::Accepted)?.is_break() {
            self.request_stop(StopRequest::Abort)?;
        }
        Ok(())
    }

    /// Report cleanup of a normal tag only. Abort and failure use separate drain stages.
    #[inline]
    pub(super) fn verify_completion<R: RetainedResults<E::Permits>>(
        &mut self,
        previous: Option<Tag>,
        typed: &mut R,
    ) -> Result<(), ExecutionError> {
        if R::VERIFY && self.current.is_none() && self.failure.is_none() {
            if let Some(tag) = previous {
                if typed.verify(Verification::Complete(tag))?.is_break() {
                    self.request_stop(StopRequest::Abort)?;
                }
            }
        }
        Ok(())
    }

    /// Closed logical runs have no external arrivals. Only the queue and application
    /// boundary can end the silent interval, including when the queue becomes empty.
    fn check_verification<R: RetainedResults<E::Permits>>(
        &mut self,
        typed: &mut R,
    ) -> Result<bool, ExecutionError> {
        use core::ops::Bound;
        if self.current.is_some()
            || self.modal.is_some()
            || !matches!(self.phase, Phase::Work)
            || self.failure.is_some()
            || self.lifecycle.pending.is_some()
            || self.lifecycle.abort
            || self.lifecycle.shutdown_started
            || !matches!(self.lifecycle.stage, ShutdownStage::Normal)
        {
            return Ok(false);
        }
        // A verified native run can drain beyond the application request.
        // The monitor checks that request independently at its acceptance tag.
        if let Some(cutoff) = typed.guard() {
            self.set_stop_boundary(cutoff);
        }
        let next = self
            .storage
            .parts()
            .events
            .peek()
            .filter(|event| event.suspended.is_none())
            .map(|event| event.tag)
            .into_iter()
            .chain(self.lifecycle.stop)
            .min();
        let limit = typed.verification_limit();
        let cutoff = match limit {
            Bound::Included(tag) => next.is_none_or(|next| next > tag),
            Bound::Excluded(tag) => next.is_none_or(|next| next >= tag),
            Bound::Unbounded => false,
        };
        let point = if cutoff {
            Verification::Limit
        } else if let Some(tag) = next {
            Verification::BeforeAdvance(tag)
        } else {
            return Ok(false);
        };
        if typed.verify(point)?.is_break() || cutoff {
            self.request_stop(StopRequest::Abort)?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Bound a closed logical replay only when ordinary work below the limit has drained.
    /// Ordinary guards defer to an earlier application stop. External replay restores the recorded drain.
    #[inline]
    pub(super) fn check_guard<R: RetainedResults<E::Permits>>(
        &mut self,
        typed: &mut R,
    ) -> Result<bool, ExecutionError> {
        if R::VERIFY {
            return self.check_verification(typed);
        }
        if !R::CAPTURE {
            return Ok(false);
        }
        let Some(limit) = typed.guard() else {
            return Ok(false);
        };
        if R::EXTERNAL_CUTOFF {
            if self.current.is_none()
                && matches!(self.phase, Phase::Work)
                && self.lifecycle.pending.is_none()
                && !self.lifecycle.shutdown_started
                && !self.lifecycle.abort
                && self.failure.is_none()
            {
                self.set_stop_boundary(limit);
            }
            return Ok(false);
        }
        if self.current.is_none()
            && matches!(self.phase, Phase::Work)
            && self.lifecycle.pending.is_none()
            && !self.lifecycle.shutdown_started
            && self.lifecycle.stop.is_none_or(|tag| tag > limit)
            && !self
                .storage
                .parts()
                .events
                .peek()
                .is_some_and(|event| event.suspended.is_none() && event.tag < limit)
        {
            typed.accepted(Accepted::Guard, self)?;
            self.set_stop_boundary(limit);
            return Ok(true);
        }
        Ok(false)
    }

    /// Every occupied lane belongs to the current tag. Cleanup retires all lanes before advancing it.
    pub(super) fn invocation_tag(&self) -> Tag {
        self.current.expect("occupied lane at current tag")
    }

    /// Starts a fresh logical tag and checks it against the stop boundary.
    pub(super) fn enter_tag(&mut self, tag: Tag) {
        self.executed_current = false;
        self.current = Some(tag);
        self.current_reaches_stop = self.lifecycle.excludes(tag);
    }

    /// Sets an exclusive stop tag and rechecks the current tag.
    pub(super) fn set_stop_boundary(&mut self, stop: Tag) {
        self.lifecycle.inclusive = false;
        self.lifecycle.stop = Some(stop);
        self.current_reaches_stop = self.current.is_some_and(|tag| tag >= stop);
    }

    /// Checks the issued body before any subsequent turn can change its tag.
    pub(crate) fn current_invocation_canceled(&self) -> bool {
        debug_assert!(self.current.is_some());
        self.failure.is_some()
            || self.lifecycle.abort
            || (!self.lifecycle.shutdown_started && self.current_reaches_stop)
    }

    /// Applies shared failure and stop precedence to an unstarted callback.
    pub(crate) fn invocation_tag_canceled(&self, tag: Tag) -> bool {
        self.failure.is_some()
            || self.lifecycle.abort
            || (!self.lifecycle.shutdown_started && self.lifecycle.excludes(tag))
    }
    /// Reports readiness for the checked batch driver after its width validation.
    pub(crate) fn batch_ready_for_execution(&self) -> bool {
        self.issued_count() > 0 && self.batch_waiting()
    }

    /// Checks whether reserved lifecycle control still requires owner accounting before callback entry.
    pub(crate) fn has_pending_control(&self) -> bool {
        self.lifecycle.pending.is_some()
    }

    /// Reports whether a new reserved stop request still requires its initial physical sample.
    pub(crate) fn control_needs_clock(&self) -> bool {
        matches!(self.lifecycle.pending, Some(StopRequest::Graceful { .. }))
            && self.lifecycle.assign.is_none()
    }
    /// Hosted failure and abort cleanup need no further application-clock evidence.
    pub(crate) fn skips_cleanup_clock(&self) -> bool {
        self.lifecycle.delegated
            && (self.failure.is_some()
                || self.lifecycle.abort
                || matches!(self.lifecycle.pending, Some(StopRequest::Abort)))
    }
    /// Selects the retained failure, abort, idle, or graceful terminal classification.
    pub(super) fn terminal(&self) -> Terminal {
        if let Some(error) = self.failure {
            Terminal::Failed(error)
        } else if self.lifecycle.abort {
            Terminal::Aborted
        } else if self.lifecycle.idle_stop {
            Terminal::Idle
        } else {
            Terminal::Graceful
        }
    }
    /// Calculates a checked stop tag after current execution and native clock evidence.
    pub(super) fn stop_base(&self, delay: Duration) -> Result<Tag, ExecutionError> {
        let base = if matches!(self.phase, Phase::Startup(..)) && self.current.is_none() {
            Tag::ZERO
        } else {
            Tag::new(
                self.sample.map_or_else(
                    || {
                        self.current
                            .or(self.last_executed)
                            .unwrap_or(Tag::ZERO)
                            .offset()
                    },
                    |s| s.elapsed,
                ),
                0,
            )
        };
        let mut tag = if delay.is_zero() {
            base
        } else {
            base.checked_delay(delay)
                .map_err(|_| ExecutionError::Timing)?
        };
        if let Some(current) = self.current.or(self.last_executed) {
            if tag <= current {
                tag = current
                    .shutdown_successor()
                    .map_err(|_| ExecutionError::Timing)?;
            }
        }
        Ok(self
            .boundary
            .source_floor()
            .map_or(tag, |floor| floor.max(tag)))
    }
    /// Reserves automatic stop only after work, effects, and serialized admission remain quiescent.
    pub(super) fn try_idle_stop<G: AdmissionGate>(
        &mut self,
        gate: &mut G,
    ) -> Result<bool, ExecutionError> {
        if self.lifecycle.idle != IdlePolicy::StopWhenIdle
            || self.lifecycle.stop.is_some()
            || self.active_invocations() > 0
            || self.modal.is_some()
            || self.current.is_some()
            || !matches!(self.phase, Phase::Work)
            || !self.storage.parts().events.is_empty()
            || self.effects.any_pending()
        {
            return Ok(false);
        }
        let stable = gate.with(|s| self.boundary.is_current(s) && *s.outstanding == 0);
        if !stable {
            return Ok(false);
        }
        self.lifecycle.idle_stop = true;
        self.lifecycle.pending = Some(StopRequest::Graceful {
            delay: Duration::ZERO,
        });
        self.boundary.restart_ingress();
        Ok(true)
    }
}
