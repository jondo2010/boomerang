//! Selects reactions from the machine's canonical ready rows.
//!
//! A compiler-ranked index replaces the bounded row scan when storage supplies one.
//!
//! Each scan removes its best candidate and rebuilds bounds for the remaining candidates.
//! Trigger propagation expands those bounds before the next scan, including lower-ranked rows.
//! Modal maintenance only clears readiness, so stale bounds cause extra inspection without lost work.
//! A shared dependency level and priority permit immediate selection of the first eligible index.
//!
//! `Selection` retains ready bounds and route-blocking evidence across interrupted scans and dispatch.
//! Only a new scan clears the retained blocking revision.
//! Route checks borrow admission through the current work context.
use super::*;
use boomerang_runtime_types::image::RouteDirection;

/// Ready work and revision-specific route blocking for one machine's reaction selection.
#[derive(Default)]
pub(super) struct Selection {
    /// Bounds of the reaction rows that still need inspection.
    ready: ReadyRange,
    /// Admission revision at which route progress blocked selection.
    waiting_revision: Option<u64>,
}

/// Inclusive typed bounds over ready rows; `None` represents an empty candidate set.
#[derive(Default)]
pub(super) struct ReadyRange {
    /// Inclusive row bounds, including any uninspected suffix from an equal-rank scan.
    pub(super) rows: Option<(ReactionIndex, ReactionIndex)>,
    /// Shared dependency level and priority, or `None` when pending ranks differ.
    pub(super) rank: Option<(u32, u32)>,
}

impl Selection {
    /// Includes a newly ready row or a retained candidate with its immutable scheduling rank.
    pub(super) fn insert(&mut self, reaction: ReactionIndex, image: &LocalScheduleView<'_>) {
        let (rank, _) = image.reaction_order(reaction);
        self.include((reaction, reaction), Some(rank));
    }

    /// Retains bounds whose ready rows share the supplied rank, or contain mixed ranks.
    pub(super) fn include(
        &mut self,
        rows: (ReactionIndex, ReactionIndex),
        rank: Option<(u32, u32)>,
    ) {
        if let Some((first, last)) = &mut self.ready.rows {
            *first = (*first).min(rows.0);
            *last = (*last).max(rows.1);
            if self.ready.rank != rank {
                self.ready.rank = None;
            }
        } else {
            self.ready.rows = Some(rows);
            self.ready.rank = rank;
        }
    }

    /// Starts a new scan with pending bounds and clears only the preceding scan's route wait.
    pub(super) fn begin_scan(&mut self) -> ReadyRange {
        self.waiting_revision = None;
        core::mem::take(&mut self.ready)
    }

    /// Records the first blocking route's admission revision during the current scan.
    fn wait_for_route(&mut self, revision: u64) {
        self.waiting_revision.get_or_insert(revision);
    }

    /// Tests whether this scan encountered a route that prevented selection.
    fn has_route_wait(&self) -> bool {
        self.waiting_revision.is_some()
    }

    /// Tests whether the retained route wait still refers to the inspected admission revision.
    pub(super) fn waits_at(&self, revision: u64) -> bool {
        self.waiting_revision == Some(revision)
    }
}

impl<S: SchedulerStorage, E: EffectPolicy> Machine<'_, S, E> {
    /// Indexes a ready row through the storage selected for this machine.
    #[inline]
    pub(super) fn index_ready(&mut self, reaction: ReactionIndex) {
        if S::RANKED_READY {
            self.storage.insert_ranked_ready(reaction);
        } else {
            self.selection.insert(reaction, self.prepared.image());
        }
    }

    /// Selects one candidate or advances the existing bounded scan.
    #[inline(always)]
    pub(super) fn select_ready(&mut self) -> Result<WorkStep, ExecutionError> {
        if S::RANKED_READY {
            if let Some(reaction) = self.storage.pop_ranked_ready() {
                // Shutdown can clear a canonical row while its rank is still indexed.
                if self.storage.parts().reactions[reaction].ready {
                    return Ok(WorkStep::Selected(reaction));
                }
                return Ok(WorkStep::Progress);
            }
            return self.step_selection(Keys::empty(), false, None);
        }

        let range = self.selection.begin_scan();
        let keys = range
            .rows
            .map_or_else(Keys::empty, |(first, last)| Keys::inclusive(first, last));
        self.step_selection(keys, range.rank.is_some(), None)
    }

    /// Checks one inbound route before the candidate rejoins ordinary selection.
    pub(super) fn step_route_check(
        &mut self,
        state: &super::super::admission::AdmissionState<'_>,
        earliest: Option<Tag>,
    ) -> Result<WorkStep, ExecutionError> {
        let Phase::CheckRoute {
            reaction,
            mut routes,
            keys,
            uniform,
            best,
        } = self.phase
        else {
            unreachable!()
        };
        let tag = self.current.ok_or(ExecutionError::Invocation)?;
        if self
            .storage
            .parts()
            .events
            .peek()
            .is_some_and(|event| event.suspended.is_none() && event.tag <= tag)
            || earliest.is_some_and(|floor| floor <= tag)
        {
            self.selection.insert(reaction, self.prepared.image());
            if let Some(best) = best {
                self.selection.insert(best, self.prepared.image());
            }
            if let Some(rows) = keys.remaining() {
                self.selection.include(rows, None);
            }
            if self.active_invocations() > 0 {
                self.finish_filling();
            }
            self.phase = Phase::Work;
            return Ok(WorkStep::Progress);
        }
        let Some(route) = routes.next() else {
            return self.consider_candidate(reaction, keys, uniform, best, true);
        };
        let row = &self.image().enclave().routes()[route];
        let blocked = !*state.closed
            && row.direction() == RouteDirection::Inbound
            && row.timing_domain() == TimingDomain::Logical
            && self
                .image()
                .route_reactions(route)
                .binary_search(&reaction)
                .is_ok()
            && !state.routes[route].progress.excludes(tag);
        if blocked {
            self.consider_candidate(reaction, keys, uniform, best, false)
        } else {
            self.phase = Phase::CheckRoute {
                reaction,
                routes,
                keys,
                uniform,
                best,
            };
            Ok(WorkStep::Progress)
        }
    }

    /// Inspects one reaction row or reserves the selected invocation identity and permit quota.
    pub(super) fn step_selection(
        &mut self,
        mut keys: Keys<ReactionIndex>,
        uniform: bool,
        best: Option<ReactionIndex>,
    ) -> Result<WorkStep, ExecutionError> {
        let image = self.prepared.image().enclave();

        if let Some(key) = keys.next() {
            if !image.routes().is_empty() && self.storage.parts().reactions[key].ready {
                self.phase = Phase::CheckRoute {
                    reaction: key,
                    routes: image.routes().keys(),
                    keys,
                    uniform,
                    best,
                };
                return Ok(WorkStep::Progress);
            }
            return self.consider_candidate(key, keys, uniform, best, true);
        } else if let Some(reaction) = best {
            return Ok(WorkStep::Selected(reaction));
        } else if self.active_invocations() > 0 {
            self.finish_filling();
            self.phase = Phase::Work;
        } else if self.selection.has_route_wait() {
            self.phase = Phase::Work;
        } else {
            self.finish_ordinary_work();
        }
        Ok(WorkStep::Progress)
    }

    /// Checks eligibility and retains the best candidate in scheduler order.
    #[inline(never)]
    pub(super) fn consider_candidate(
        &mut self,
        key: ReactionIndex,
        keys: Keys<ReactionIndex>,
        uniform: bool,
        best: Option<ReactionIndex>,
        allowed: bool,
    ) -> Result<WorkStep, ExecutionError> {
        let image = self.prepared.image().enclave();
        let reaction = &image.reactions()[key];
        let parts = self.storage.parts();
        let free = if S::SINGLE_LANE {
            parts.invocations[BatchSlot::new(0)].is_empty()
        } else {
            parts.reactors[reaction.reactor()].invocation.is_none()
        };
        // Only an injected shutdown reaction can run after its scope exits.
        let eligible = parts.scopes[reaction.scope()].active || parts.reactions[key].shutdown;
        if allowed && free && uniform && parts.reactions[key].ready && eligible {
            // Equal dependency levels and priorities leave index order as the only tie-breaker.
            let (rank, _) = self.prepared.image().reaction_order(key);
            if let Some(rows) = keys.remaining() {
                self.selection.include(rows, Some(rank));
            }
            return Ok(WorkStep::Selected(key));
        }
        let candidate = if allowed && free && parts.reactions[key].ready && eligible {
            let rank = |r| self.prepared.image().reaction_order(r);
            Some(match best {
                Some(previous) if rank(previous) < rank(key) => {
                    self.selection.insert(key, self.prepared.image());
                    previous
                }
                Some(previous) => {
                    self.selection.insert(previous, self.prepared.image());
                    key
                }
                None => key,
            })
        } else {
            // History activation can make supplied inactive readiness eligible later.
            if parts.reactions[key].ready {
                if !allowed {
                    self.selection.wait_for_route(self.boundary.revision());
                }
                self.selection.insert(key, self.prepared.image());
            }
            best
        };
        self.phase = Phase::Select(keys, uniform, candidate);
        Ok(WorkStep::Progress)
    }

    /// Reserves one selected identity without a separate empty selection unit.
    #[inline(always)]
    pub(super) fn prepare_selected(
        &mut self,
        reaction: ReactionIndex,
        extra: &mut u32,
        output: &mut StepOutput<E::Permits>,
    ) -> Result<WorkResult, ExecutionError> {
        let tag = self.current.unwrap();
        let level = self.image().enclave().reactions()[reaction].dependency_level();
        if !S::RANKED_READY
            && self
                .batch
                .frontier
                .is_some_and(|frontier| frontier != (tag, level))
        {
            self.selection.insert(reaction, self.prepared.image());
            self.finish_filling();
            self.phase = Phase::Work;
            return Ok(WorkResult::Progress);
        }
        let permits = if *extra > 0 && self.lifecycle.authored.is_none() {
            self.effects.immediate_permits()
        } else {
            None
        };
        let state = if permits.is_some() {
            State::Issued
        } else {
            State::Preparing
        };
        let slot = self.reserve_selected(reaction, state)?;
        if let Some(permits) = permits {
            *extra -= 1;
            self.phase = Phase::Work;
            output.emit(Handoff::Invoke { slot, permits });
            Ok(WorkResult::Ready)
        } else {
            self.phase = Phase::Prepare;
            if self.lifecycle.authored.is_some() {
                output.emit(Handoff::Continue);
                Ok(WorkResult::Ready)
            } else if *extra > 0 {
                *extra -= 1;
                self.step_preparation(output)
            } else {
                Ok(WorkResult::Progress)
            }
        }
    }
    /// Records the selected identity and consumes the readiness mark at this tag.
    pub(super) fn reserve_selected(
        &mut self,
        reaction: ReactionIndex,
        state: State,
    ) -> Result<crate::storage::BatchSlot, ExecutionError> {
        let tag = self.current.expect("selection at current tag");
        let sequence = self.next_sequence()?;
        let slot = self.reserve_invocation(reaction, sequence, tag, state)?;
        self.consume_ready(reaction);
        Ok(slot)
    }

    /// Records a selected reaction before its first preparation unit.
    #[inline]
    pub(super) fn consume_ready(&mut self, reaction: ReactionIndex) {
        let row = &mut self.storage.parts().reactions[reaction];
        row.ready = false;
        row.last = self.current;
    }
}
