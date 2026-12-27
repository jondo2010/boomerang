//! The fixed-capacity ledger selected for deferred external operations.
//!
//! The machine prepares operation records before it issues invocation permits.
//! A permit carries an execution-scoped operation identity and records whether the binding submitted that operation.
//! The invocation report later transfers those permits back to this ledger.
//! An acknowledgment can arrive first; the ledger retains it until submission evidence also exists.
//!
//! Maintenance first consumes acknowledgment ingress, then invocation reports, then resolved-record scans.
//! Each call processes one bounded unit and reports whether the owning reactor receives a resolved outcome.
//! An unresolved submitted operation stays accountable even when no internal maintenance remains.
//! Resolved records become tombstones so duplicate and stale acknowledgments retain explicit outcomes.
//! This ledger stores identities and outcome evidence, never device ownership or application payload values.
//!
//! The owning reactor and invocation tag connect each device operation back to the logical model that issued it.
//! An acknowledgment is maintenance evidence for that operation, not an action event that implicitly retriggers a reaction.
//! A simulation observer can consume the resulting completion evidence through its integration layer, but observer presence never selects this storage.

use super::*;

use crate::{
    error::{ExecutionError, SetupError},
    storage::{inline_table, BatchSlot, Handle, InlineTable, OperationId, OperationSlot},
    time::{ExecutionEpoch, ProgressBound},
};

use boomerang_runtime_types::image::{LocalCapacityImage, ReactorIndex};

tinymap::key_type!(
    /// Position in one invocation's pre-reserved operation permit set.
    pub PermitIndex
);

/// One reserved operation identity with actual submission evidence.
#[derive(Debug)]
struct Permit {
    /// Generational identity reserved before device submission.
    id: OperationId,
    /// The callback published submission before device access.
    submitted: bool,
}

/// Authority to resolve exactly one operation. The worker cannot choose the identity or tag.
///
/// The delivery adapter must publish without waiting. It must fault the execution if it cannot deliver.
/// Dropping the handle reports an uncertain outcome. The driver owns the command until resolution.
#[must_use]
pub struct CompletionHandle<F: FnOnce(OperationId, DeferredOutcome)> {
    /// Identity selected by the scheduler before submission.
    id: OperationId,
    /// Single-use return path. Consumption prevents a second report on drop.
    deliver: Option<F>,
}

impl<F: FnOnce(OperationId, DeferredOutcome)> CompletionHandle<F> {
    /// Return the final device outcome to the execution owner.
    pub fn resolve(mut self, outcome: DeferredOutcome) {
        self.deliver.take().unwrap()(self.id, outcome);
    }
}
impl<F: FnOnce(OperationId, DeferredOutcome)> Drop for CompletionHandle<F> {
    fn drop(&mut self) {
        if let Some(deliver) = self.deliver.take() {
            deliver(self.id, DeferredOutcome::Unknown);
        }
    }
}

/// Owned deferred-operation permissions carried by one invocation ticket.
///
/// Preparation has already reserved a ledger record for every permit in the prefix.
/// Before device access, the binding marks the selected permit submitted and obtains its operation identity.
/// The complete set returns with the ticket so unused permits can be reclaimed and submitted operations remain accountable.
#[derive(Debug)]
pub struct Permits<const N: usize> {
    /// Reserved invocation lane that owns this permit return.
    slot: BatchSlot,
    /// Execution timeline that owns these reserved operation identities.
    epoch: ExecutionEpoch,
    /// Invocation sequence that owns this permit set.
    sequence: u64,
    /// Fixed slots for the invocation's reserved operation permits.
    rows: [Option<Permit>; N],
    /// Length of the reserved permit prefix, including rows consumed during report application.
    len: usize,
    /// Number of permits submitted before callback return.
    submitted: u32,
}

impl<const N: usize> Permits<N> {
    /// Creates an empty permit set for one execution epoch and invocation sequence.
    fn new(epoch: ExecutionEpoch, sequence: u64, slot: BatchSlot) -> Self {
        Self {
            slot,
            epoch,
            sequence,
            rows: core::array::from_fn(|_| None),
            len: 0,
            submitted: 0,
        }
    }
    /// Returns the declared reservation count.
    pub fn len(&self) -> usize {
        self.len
    }
    /// Returns whether this invocation has no deferred permits.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    /// Reads the pre-reserved operation identity without starting its submission protocol.
    ///
    /// This lookup alone does not authorize acknowledgment as an actual submitted operation.
    /// Use [`Self::submit`] before handing the identity to a device that can acknowledge it.
    pub fn identity(&self, index: PermitIndex) -> Result<OperationId, ExecutionError> {
        self.rows
            .get(index.as_u32() as usize)
            .and_then(Option::as_ref)
            .map(|p| p.id)
            .ok_or(ExecutionError::StaleIdentity)
    }
    /// Mark the operation submitted before giving the handle to the driver.
    /// The supplied return path must retain the report even if it arrives before callback return.
    pub fn submit_with<F: FnOnce(OperationId, DeferredOutcome)>(
        &mut self,
        index: PermitIndex,
        deliver: F,
    ) -> Result<CompletionHandle<F>, ExecutionError> {
        Ok(CompletionHandle {
            id: self.submit(index)?,
            deliver: Some(deliver),
        })
    }
    /// Marks one reserved permit submitted before the binding gives its identity to a device.
    ///
    /// That ordering lets the ledger retain an acknowledgment that arrives before callback return.
    /// A second submission of the same permit returns `Effect`; an invalid permit index returns `StaleIdentity`.
    pub fn submit(&mut self, index: PermitIndex) -> Result<OperationId, ExecutionError> {
        let permit = self
            .rows
            .get_mut(index.as_u32() as usize)
            .and_then(Option::as_mut)
            .ok_or(ExecutionError::StaleIdentity)?;
        if permit.submitted {
            return Err(ExecutionError::Effect);
        }
        permit.submitted = true;
        self.submitted += 1;
        Ok(permit.id)
    }
}

/// Canonical deferred-operation ownership and retained device outcome.
struct Record {
    /// Invocation ownership, tag, and quota that created this operation.
    request: EffectReservation,
    /// Confirmed callback identity, including deadline replacement.
    submitted_by: Option<ReactionIndex>,
    /// Retained device outcome, including an acknowledgment before report return.
    ack: Option<DeferredOutcome>,
}

/// Evidence retained after an operation record becomes reusable.
#[derive(Clone, Copy)]
enum Tombstone {
    /// The invocation returned this permit without submitting an operation.
    Unused,
    /// The operation resolved with the retained device outcome.
    Resolved(
        #[doc = "Retained terminal outcome used to validate duplicate acknowledgments."]
        DeferredOutcome,
    ),
}

/// Reusable operation slot with current and previous outcome evidence.
#[derive(Default)]
struct Entry {
    /// Reuse generation that rejects stale operation identities.
    generation: u64,
    /// Current operation obligation, or an unused slot.
    record: Option<Record>,
    /// Previous terminal outcome retained for duplicate validation.
    last: Option<Tombstone>,
}

/// One bounded device-outcome publication awaiting owner application.
#[derive(Clone, Copy)]
struct Acknowledgment {
    /// Operation identity supplied by the device binding.
    id: OperationId,
    /// Actual device outcome retained for bounded application.
    outcome: DeferredOutcome,
}

/// Partial bounded permit reservation before invocation dispatch.
struct Preparation<const N: usize> {
    /// Reservation contract for the invocation awaiting dispatch.
    request: EffectReservation,
    /// Next operation slot to inspect for reservation.
    cursor: usize,
    /// Owned permits accumulated before ticket dispatch.
    permits: Permits<N>,
}

/// One owned permit return in the bounded maintenance queue.
struct Report<const N: usize> {
    /// Sequence of the validated machine ticket, separate from returned permit evidence.
    sequence: u64,
    /// Actual callback selected by the scheduler.
    reaction: ReactionIndex,
    /// Returned permit ownership, including its checked invocation sequence.
    permits: Permits<N>,
    /// Next permit entry for bounded application.
    index: usize,
    /// Next queued invocation lane.
    next: Option<BatchSlot>,
}

/// The concrete deferred ledger used when the execution selects bounded external operations.
///
/// `N` bounds operation records and permit backing. `A` bounds acknowledgment ingress.
/// `B` bounds returned permit sets and defaults to one for sequential execution.
/// The image selects capacities within those bounds during setup.
/// Records retain the owning reactor, invocation tag, submission evidence, and driver result until resolution.
/// The ledger owns no device, clock, application payload, or observer request state.
pub struct BoundedDeferred<const N: usize, const A: usize, const B: usize = 1> {
    /// Execution timeline that owns all operation and acknowledgment records.
    epoch: ExecutionEpoch,
    /// Number of operation records with unresolved obligations.
    pending: u32,
    /// Complete typed operation domain with checked reuse generations.
    slots: InlineTable<OperationSlot, Entry, N>,
    /// Fixed ring buffer for device outcome ingress.
    acknowledgments: [Option<Acknowledgment>; A],
    /// Index of the next acknowledgment to apply.
    ack_read: usize,
    /// Number of occupied acknowledgment ring slots.
    ack_len: usize,
    /// Selected acknowledgment capacity validated during setup.
    ack_capacity: usize,
    /// Partial permit reservation for the next invocation.
    preparation: Option<Preparation<N>>,
    /// Returned permit sets indexed by the issuing invocation lane.
    reports: InlineTable<BatchSlot, Option<Report<N>>, B>,
    /// Oldest returned permit set awaiting bounded application.
    report_head: Option<BatchSlot>,
    /// New returns append to this queue without scanning active lanes.
    report_tail: Option<BatchSlot>,
    /// Next operation slot to inspect for terminal outcome folding.
    scan: Option<usize>,
}

impl<const N: usize, const A: usize, const B: usize> BoundedDeferred<N, A, B> {
    /// Seals the declared operation domain and validates acknowledgment capacity.
    pub fn new(
        capacities: LocalCapacityImage,
        epoch: ExecutionEpoch,
    ) -> Result<Self, ExecutionError> {
        if capacities.acknowledgments as usize > A {
            return Err(ExecutionError::Capacity {
                resource: "acknowledgments",
            });
        }
        Ok(Self {
            epoch,
            pending: 0,
            slots: inline_table(capacities.deferred_operations as usize, |_| {
                Entry::default()
            })?,
            acknowledgments: core::array::from_fn(|_| None),
            ack_read: 0,
            ack_len: 0,
            ack_capacity: capacities.acknowledgments as usize,
            preparation: None,
            reports: inline_table(capacities.active_invocations as usize, |_| None)?,
            report_head: None,
            report_tail: None,
            scan: None,
        })
    }
    /// Fold at most one submission. Only terminal cleanup can resolve a missing acknowledgment.
    fn scan_record(&mut self, index: usize, cancel: bool) -> EffectStep {
        let Some(slot) = self.slots.as_ref().keys().nth(index) else {
            self.scan = None;
            return EffectStep::Progress;
        };
        self.scan = Some(index + 1);
        let mut slots = self.slots.as_mut();
        let entry = &mut slots[slot];
        let Some(record) = &entry.record else {
            return EffectStep::Progress;
        };
        if record.submitted_by.is_none() {
            return EffectStep::Progress;
        }
        let Some(outcome) = record
            .ack
            .or_else(|| cancel.then_some(DeferredOutcome::Unknown))
        else {
            return EffectStep::Progress;
        };
        let update = EffectUpdate {
            reactor: record.request.reactor,
            outcome,
        };
        self.pending -= 1;
        entry.record = None;
        entry.last = Some(Tombstone::Resolved(outcome));
        EffectStep::Resolved(update)
    }
    /// Validates an operation identity against the execution epoch and current slot generation.
    fn entry(&self, id: OperationId) -> Result<&Entry, ExecutionError> {
        if id.epoch != self.epoch {
            return Err(ExecutionError::StaleIdentity);
        }
        self.slots
            .as_ref()
            .get(id.slot)
            .filter(|e| e.generation == id.generation)
            .ok_or(ExecutionError::StaleIdentity)
    }
    /// Admits one outcome or rejects it without discarding existing records.
    /// Reject duplicate reports without changing the first outcome.
    pub fn acknowledge(
        &mut self,
        id: OperationId,
        outcome: DeferredOutcome,
    ) -> Result<(), ExecutionError> {
        let entry = self.entry(id)?;
        let known = match &entry.record {
            Some(record) => record.ack,
            None => match entry.last {
                Some(Tombstone::Resolved(known)) => Some(known),
                Some(Tombstone::Unused) => return Err(ExecutionError::Effect),
                None => return Err(ExecutionError::StaleIdentity),
            },
        };
        if known.is_some()
            || self
                .acknowledgments
                .iter()
                .flatten()
                .any(|ack| ack.id == id)
        {
            return Err(ExecutionError::Effect);
        }
        if self.ack_len == self.ack_capacity {
            return Err(ExecutionError::Capacity {
                resource: "acknowledgments",
            });
        }
        self.acknowledgments[(self.ack_read + self.ack_len) % A] =
            Some(Acknowledgment { id, outcome });
        self.ack_len += 1;
        Ok(())
    }
    /// Reads retained outcome evidence, including acknowledgments not yet applied by the owner.
    pub fn outcome(&self, id: OperationId) -> Result<Option<DeferredOutcome>, ExecutionError> {
        let entry = self.entry(id)?;
        if let Some(record) = &entry.record {
            Ok(record.ack.or_else(|| {
                self.acknowledgments
                    .iter()
                    .flatten()
                    .find(|ack| ack.id == id)
                    .map(|ack| ack.outcome)
            }))
        } else {
            match entry.last {
                Some(Tombstone::Resolved(outcome)) => Ok(Some(outcome)),
                Some(Tombstone::Unused) => Err(ExecutionError::Effect),
                None => Err(ExecutionError::StaleIdentity),
            }
        }
    }
    /// Retains an unknown external outcome after an independent driver timeout.
    pub fn timeout(&mut self, id: OperationId) -> Result<(), ExecutionError> {
        if let Some(outcome) = self.outcome(id)? {
            return if outcome == DeferredOutcome::Committed {
                Ok(())
            } else {
                Err(ExecutionError::Effect)
            };
        }
        let mut slots = self.slots.as_mut();
        let record = slots[id.slot]
            .record
            .as_mut()
            .ok_or(ExecutionError::StaleIdentity)?;
        record.ack = Some(DeferredOutcome::Unknown);
        self.scan = Some(0);
        Err(ExecutionError::Effect)
    }
}

impl<const N: usize, const A: usize, const B: usize> EffectPolicy for BoundedDeferred<N, A, B> {
    /// Owned bounded operation permits for each deferred invocation.
    type Permits = Permits<N>;
    /// Reports that this policy reserves and tracks deferred operations.
    fn supports_deferred(&self) -> bool {
        true
    }
    /// Rejects insufficient capacity, foreign epochs, and nonempty initial effect state.
    fn validate(
        &self,
        c: LocalCapacityImage,
        epoch: ExecutionEpoch,
    ) -> Result<(), SetupError<'static>> {
        if epoch != self.epoch
            || self.slots.len() < c.deferred_operations as usize
            || self.ack_capacity < c.acknowledgments as usize
            || self.slots.as_ref().values().any(|e| e.record.is_some())
            || self.ack_len > 0
            || self.reports.len() < c.active_invocations as usize
            || self.report_head.is_some()
            || self.preparation.is_some()
        {
            return Err(SetupError::Capacity {
                resource: "effect storage",
            });
        }
        Ok(())
    }
    /// Reserves one operation row or transfers the completed permit set before dispatch.
    fn prepare(
        &mut self,
        request: EffectReservation,
    ) -> Result<Option<Self::Permits>, ExecutionError> {
        if request.epoch != self.epoch {
            return Err(ExecutionError::StaleIdentity);
        }
        if request.quota == 0 {
            return Ok(Some(Permits::new(
                request.epoch,
                request.sequence,
                request.slot,
            )));
        }
        if self.preparation.is_none() {
            self.preparation = Some(Preparation {
                request,
                cursor: 0,
                permits: Permits::new(request.epoch, request.sequence, request.slot),
            });
        }
        let preparation = self.preparation.as_mut().unwrap();
        if preparation.request != request {
            return Err(ExecutionError::Invocation);
        }
        if preparation.permits.len == request.quota as usize {
            return Ok(Some(self.preparation.take().unwrap().permits));
        }
        let Some(slot) = self.slots.as_ref().keys().nth(preparation.cursor) else {
            return Err(ExecutionError::Capacity {
                resource: "operations",
            });
        };
        preparation.cursor += 1;
        let mut slots = self.slots.as_mut();
        let entry = &mut slots[slot];
        if entry.record.is_none() && entry.generation < u64::MAX {
            entry.generation += 1;
            entry.last = None;
            let id = Handle {
                epoch: self.epoch,
                slot,
                generation: entry.generation,
            };
            self.pending += 1;
            entry.record = Some(Record {
                request,
                submitted_by: None,
                ack: None,
            });
            preparation.permits.rows[preparation.permits.len] = Some(Permit {
                id,
                submitted: false,
            });
            preparation.permits.len += 1;
        }
        Ok(None)
    }
    /// Returns one unused preparation permit and reports when cancellation completes.
    fn cancel_preparation(&mut self) -> Result<bool, ExecutionError> {
        let Some(preparation) = self.preparation.as_mut() else {
            return Ok(true);
        };
        if preparation.permits.len == 0 {
            self.preparation = None;
            return Ok(true);
        }
        preparation.permits.len -= 1;
        let permit = preparation.permits.rows[preparation.permits.len]
            .take()
            .unwrap();
        let entry = &mut self.slots.as_mut()[permit.id.slot];
        if entry.generation != permit.id.generation
            || entry
                .record
                .as_ref()
                .is_some_and(|r| r.submitted_by.is_some() || r.ack.is_some())
        {
            return Err(ExecutionError::Effect);
        }
        entry.record = None;
        entry.last = Some(Tombstone::Unused);
        self.pending -= 1;
        Ok(false)
    }
    /// Reads the actual submission count retained by the owned invocation permits.
    fn submitted(&self, permits: &Self::Permits) -> u32 {
        permits.submitted
    }
    /// Accepts one epoch-qualified permit report for bounded application on later turns.
    fn report(
        &mut self,
        slot: crate::storage::BatchSlot,
        sequence: u64,
        reaction: ReactionIndex,
        permits: Self::Permits,
    ) -> Result<(), ExecutionError> {
        if self.reports.as_ref().get(slot).is_none_or(Option::is_some) {
            return Err(ExecutionError::StaleIdentity);
        }
        let valid =
            permits.epoch == self.epoch && permits.sequence == sequence && permits.slot == slot;
        self.reports.as_mut()[slot] = Some(Report {
            sequence,
            reaction,
            permits,
            index: 0,
            next: None,
        });
        if let Some(tail) = self.report_tail {
            self.reports.as_mut()[tail].as_mut().unwrap().next = Some(slot);
        } else {
            self.report_head = Some(slot);
        }
        self.report_tail = Some(slot);
        if valid {
            Ok(())
        } else {
            Err(ExecutionError::StaleIdentity)
        }
    }
    /// Checks this invocation's returned permits without inspecting another lane.
    fn applying_report(&self, slot: BatchSlot, sequence: u64) -> bool {
        self.reports
            .as_ref()
            .get(slot)
            .and_then(Option::as_ref)
            .is_some_and(|report| report.sequence == sequence)
    }
    /// Applies one acknowledgment, report entry, or terminal outcome without invoking device code.
    fn step(&mut self) -> Result<EffectStep, ExecutionError> {
        if self.ack_len > 0 {
            let ack = self.acknowledgments[self.ack_read].take().unwrap();
            self.ack_read = (self.ack_read + 1) % A;
            self.ack_len -= 1;
            self.entry(ack.id)?;
            let mut slots = self.slots.as_mut();
            let record = slots[ack.id.slot]
                .record
                .as_mut()
                .ok_or(ExecutionError::Effect)?;
            if record.ack.is_some_and(|known| known != ack.outcome) {
                return Err(ExecutionError::Effect);
            }
            record.ack = Some(ack.outcome);
            self.scan = Some(0);
            return Ok(EffectStep::Progress);
        }
        if let Some(slot) = self.report_head {
            let mut reports = self.reports.as_mut();
            let report = reports[slot].as_mut().unwrap();
            let permits = &mut report.permits;
            if report.index < permits.len {
                let permit = permits.rows[report.index].as_ref().unwrap();
                if permit.id.epoch != self.epoch {
                    return Err(ExecutionError::StaleIdentity);
                }
                let mut slots = self.slots.as_mut();
                let entry = slots
                    .get_mut(permit.id.slot)
                    .filter(|e| e.generation == permit.id.generation)
                    .ok_or(ExecutionError::StaleIdentity)?;
                let record = entry
                    .record
                    .as_mut()
                    .filter(|r| r.request.sequence == permits.sequence)
                    .ok_or(ExecutionError::StaleIdentity)?;
                if !permit.submitted && record.ack.is_some() {
                    return Err(ExecutionError::Effect);
                }
                let permit = permits.rows[report.index].take().unwrap();
                report.index += 1;
                if permit.submitted {
                    record.submitted_by = Some(report.reaction);
                    self.scan = Some(0);
                } else {
                    if record.ack.is_some() {
                        return Err(ExecutionError::Effect);
                    }
                    self.pending -= 1;
                    entry.record = None;
                    entry.last = Some(Tombstone::Unused);
                }
            } else {
                self.report_head = report.next;
                if self.report_head.is_none() {
                    self.report_tail = None;
                }
                reports[slot] = None;
            }
            return Ok(EffectStep::Progress);
        }
        Ok(match self.scan {
            Some(index) => self.scan_record(index, false),
            None => EffectStep::Idle,
        })
    }
    /// Consume queued evidence first. Resume a partial scan and wrap to any earlier unresolved slots.
    fn cancel_pending(&mut self) -> Result<EffectStep, ExecutionError> {
        if self.ack_len > 0 || self.report_head.is_some() {
            return self.step();
        }
        Ok(self.scan_record(self.scan.unwrap_or(0), true))
    }
    /// Reports whether operation records retain unresolved obligations.
    fn any_pending(&self) -> bool {
        self.pending > 0
    }
    /// Projects known terminal outcomes before the owner folds them into reactor summaries.
    fn unfolded_summary(&self, reactor: ReactorIndex) -> EffectSummary {
        let mut summary = EffectSummary {
            commitments: 0,
            failed: false,
            unknown: false,
        };
        for (slot, entry) in self.slots.as_ref().iter() {
            if let Some(record) = &entry.record {
                if record.request.reactor == reactor {
                    let id = Handle {
                        epoch: self.epoch,
                        slot,
                        generation: entry.generation,
                    };
                    // A returned ticket can still await the next maintenance turn.
                    // An acknowledgment alone does not establish submission.
                    if record.submitted_by.is_none()
                        && !self
                            .reports
                            .as_ref()
                            .get(record.request.slot)
                            .and_then(Option::as_ref)
                            .is_some_and(|report| {
                                report.sequence == record.request.sequence
                                    && report.permits.sequence == report.sequence
                                    && report.permits.slot == record.request.slot
                                    && report.permits.epoch == self.epoch
                                    && report
                                        .permits
                                        .rows
                                        .iter()
                                        .flatten()
                                        .any(|p| p.submitted && p.id == id)
                            })
                    {
                        continue;
                    }
                    let outcome = record.ack.or_else(|| {
                        self.acknowledgments
                            .iter()
                            .flatten()
                            .find(|a| a.id == id)
                            .map(|a| a.outcome)
                    });
                    match outcome {
                        Some(DeferredOutcome::Committed) => summary.commitments += 1,
                        Some(DeferredOutcome::Failed) => summary.failed = true,
                        Some(DeferredOutcome::Unknown) => summary.unknown = true,
                        None => {}
                    }
                }
            }
        }
        summary
    }
    /// Checks unresolved operations owned by the reactor through the requested progress bound.
    fn pending(&self, reactor: ReactorIndex, bound: ProgressBound) -> bool {
        self.slots.as_ref().values().any(|entry| {
            entry
                .record
                .as_ref()
                .is_some_and(|r| r.request.reactor == reactor && bound.covers(r.request.tag))
        })
    }
}
