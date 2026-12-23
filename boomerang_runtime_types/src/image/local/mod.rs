//! Local scheduling policy and dependency tables for one Enclave.
//!
//! The compiler supplies reaction priorities, capacity bounds and dependency ranges.
//! A checked view pairs these tables with the Enclave image and validates optional route dependencies.

use super::*;
use tinymap::{SliceRange, TinyMapRef};

#[cfg(test)]
mod test;

mod routes;
pub use routes::{LocalRouteScheduleImage, RouteDependencyImage};

/// The replacement behavior for a missed start deadline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeadlineMiss<H> {
    /// Invoke the named same-reactor replacement.
    Handler(#[doc = "Same-reactor replacement reaction selected after a missed start deadline."] H),
    /// Record a skipped invocation.
    Skip,
    /// Execute the body under explicit profile permission.
    ExecuteLate,
    /// Fail the execution domain.
    Fault,
}

impl<H> DeadlineMiss<H> {
    /// Translate a handler identity without changing the selected policy.
    pub fn map_handler<T>(&self, map: impl FnOnce(&H) -> T) -> DeadlineMiss<T> {
        match self {
            Self::Handler(handler) => DeadlineMiss::Handler(map(handler)),
            Self::Skip => DeadlineMiss::Skip,
            Self::ExecuteLate => DeadlineMiss::ExecuteLate,
            Self::Fault => DeadlineMiss::Fault,
        }
    }
}

/// A resolved start-deadline policy with a dense handler key.
pub type DeadlineMissImage = DeadlineMiss<ReactionIndex>;

/// A latest physical start relative to the logical tag mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StartDeadlineImage {
    /// Relative start threshold in nanoseconds.
    pub relative_nanos: u64,
    /// Resolved replacement policy.
    pub on_miss: DeadlineMissImage,
}

/// Complete per-reaction scheduling policies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReactionPolicyImage {
    /// Lower values select earlier eligible invocations.
    pub priority: u32,
    /// Optional physical start deadline.
    pub deadline: Option<StartDeadlineImage>,
    /// Operation permits reserved before dispatch.
    pub deferred_operations: u32,
}

impl ReactionPolicyImage {
    /// Dependency level and priority of an eligible reaction. Its index breaks ties.
    pub fn rank(&self, reaction: &ReactionImage) -> (u32, u32) {
        (reaction.dependency_level(), self.priority)
    }
}

/// Local resource declarations. Byte totals retain their original image meaning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalCapacityImage {
    /// Event heap capacity.
    pub events: u32,
    /// External reservation and accepted-record capacity.
    pub admissions: u32,
    /// Maximum simultaneous invocation obligations, including returned reports.
    pub active_invocations: u32,
    /// Maximum staged commands per invocation.
    pub commands_per_invocation: u32,
    /// Pending deferred-operation capacity.
    pub deferred_operations: u32,
    /// Outcome ingress capacity.
    pub acknowledgments: u32,
    /// Maximum accounting units per machine turn.
    pub work_per_turn: u32,
}

/// Borrowed policies over the exact domains of an Enclave descriptor.
#[derive(Clone, Copy, Debug)]
pub struct LocalScheduleImage<'a> {
    /// Complete reaction policies.
    pub reactions: TinyMapRef<'a, ReactionIndex, ReactionPolicyImage>,
    /// Conservative affected-reactor lists for actions.
    pub action_dependants: TinyMapRef<'a, ActionIndex, SliceRange<ReactorIndex>>,
    /// Conservative affected-reactor lists for reactions.
    pub reaction_dependants: TinyMapRef<'a, ReactionIndex, SliceRange<ReactorIndex>>,
    /// Flattened canonical affected-reactor lists, including dormant consequences.
    pub dependants: &'a [ReactorIndex],
    /// Required bounded resources.
    pub capacities: LocalCapacityImage,
}

/// An inseparable checked descriptor and local policy companion.
#[derive(Debug)]
pub struct LocalScheduleView<'a> {
    /// Validated descriptor that owns all borrowed topology domains.
    enclave: EnclaveImageView<'a>,
    /// Validated local policies over the same descriptor domains.
    local: LocalScheduleImage<'a>,
    /// Immutable source shared by views with the same checked descriptor and policies.
    shared: Option<&'a Self>,
    /// Closed logical edges in stable boundary order.
    delays: &'a [(PortIndex, PortIndex, u64)],
    /// Optional checked local-route projection over the same canonical descriptor.
    routes: Option<LocalRouteScheduleImage<'a>>,
}

impl<'a> LocalScheduleView<'a> {
    /// Checks structure without discovering topology or initializing payloads.
    pub const fn new(
        enclave: EnclaveImageView<'a>,
        local: LocalScheduleImage<'a>,
    ) -> Result<Self, ImageValidationError<'a>> {
        /// Rejects a companion table whose length differs from its complete descriptor domain.
        macro_rules! length {
            ($table:literal,$actual:expr,$expected:expr) => {
                if $actual != $expected {
                    return Err(ImageValidationError::LocalTableLength {
                        table: $table,
                        actual: $actual,
                        expected: $expected,
                    });
                }
            };
        }
        length!(
            "reaction policies",
            local.reactions.len(),
            enclave.reactions().len()
        );
        length!(
            "action dependants",
            local.action_dependants.len(),
            enclave.actions().len()
        );
        length!(
            "reaction dependants",
            local.reaction_dependants.len(),
            enclave.reactions().len()
        );
        let c = local.capacities;
        if c.events == 0 {
            return Err(ImageValidationError::InvalidLocalPolicy {
                index: 0,
                field: "events",
            });
        }
        if c.active_invocations == 0
            || match c.active_invocations.checked_mul(c.commands_per_invocation) {
                Some(commands) => commands.checked_add(c.commands_per_invocation).is_none(),
                None => true,
            }
        {
            return Err(ImageValidationError::InvalidLocalPolicy {
                index: 0,
                field: "active_invocations",
            });
        }
        if c.commands_per_invocation == 0 {
            return Err(ImageValidationError::InvalidLocalPolicy {
                index: 0,
                field: "commands_per_invocation",
            });
        }
        if c.work_per_turn == 0 {
            return Err(ImageValidationError::InvalidLocalPolicy {
                index: 0,
                field: "work_per_turn",
            });
        }
        if (c.deferred_operations == 0) != (c.acknowledgments == 0) {
            return Err(ImageValidationError::InvalidLocalPolicy {
                index: 0,
                field: "acknowledgments",
            });
        }
        let mut i = 0;
        while i < local.reactions.len() {
            let p = &local.reactions.as_slice()[i];
            if p.deferred_operations > c.deferred_operations {
                return Err(ImageValidationError::InvalidLocalPolicy {
                    index: i as u32,
                    field: "deferred_operations",
                });
            }
            if let Some(StartDeadlineImage {
                on_miss: DeadlineMissImage::Handler(handler),
                ..
            }) = p.deadline
            {
                let h = handler.as_u32() as usize;
                if h >= local.reactions.len() {
                    return Err(ImageValidationError::ReferenceOutOfBounds {
                        table: "reaction policies",
                        index: i as u32,
                        field: "deadline handler",
                        target: "reactions",
                        referenced: handler.as_u32(),
                    });
                }
                if !enclave.reactions().as_slice()[i]
                    .reactor()
                    .const_eq(enclave.reactions().as_slice()[h].reactor())
                {
                    return Err(ImageValidationError::OwnershipMismatch {
                        table: "reaction policies",
                        index: i as u32,
                        field: "deadline handler",
                    });
                }
                if h == i || local.reactions.as_slice()[h].deadline.is_some() {
                    return Err(ImageValidationError::InvalidLocalPolicy {
                        index: i as u32,
                        field: "deadline handler chain",
                    });
                }
            }
            i += 1;
        }
        let tables = [
            ("action dependants", local.action_dependants.as_slice()),
            ("reaction dependants", local.reaction_dependants.as_slice()),
        ];
        let mut t = 0;
        while t < 2 {
            let (table, rows) = tables[t];
            let mut row = 0;
            while row < rows.len() {
                let range = rows[row];
                let start = range.start() as usize;
                let len = range.len() as usize;
                if start > local.dependants.len() || len > local.dependants.len() - start {
                    return Err(ImageValidationError::RangeOutOfBounds {
                        table,
                        index: row as u32,
                        field: "dependants",
                        target: "dependants",
                        start,
                        len,
                    });
                }
                let mut n = 0;
                while n < len {
                    let r = local.dependants[start + n];
                    if r.as_u32() as usize >= enclave.reactors().len() {
                        return Err(ImageValidationError::ReferenceOutOfBounds {
                            table,
                            index: row as u32,
                            field: "dependants",
                            target: "reactors",
                            referenced: r.as_u32(),
                        });
                    }
                    if n > 0 {
                        let prev = local.dependants[start + n - 1].as_u32();
                        if prev == r.as_u32() {
                            return Err(ImageValidationError::DuplicateEntry {
                                table,
                                index: (start + n) as u32,
                            });
                        }
                        if prev > r.as_u32() {
                            return Err(ImageValidationError::EntriesNotSorted {
                                table,
                                index: (start + n) as u32,
                            });
                        }
                    }
                    n += 1;
                }
                row += 1;
            }
            t += 1;
        }
        Ok(Self {
            enclave,
            local,
            shared: None,
            delays: &[],
            routes: None,
        })
    }

    /// Attach closed logical edges after checking port indices and timing.
    pub fn with_delays(mut self, delays: &'a [(PortIndex, PortIndex, u64)]) -> Option<Self> {
        let ports = self.enclave.ports();
        if !self.enclave.routes().is_empty()
            || delays.len() >= u32::MAX as usize
            || delays.iter().any(|&(out, input, ns)| {
                ns == 0 || ports.get(out).is_none() || ports.get(input).is_none()
            })
        {
            return None;
        }
        self.shared = None;
        self.delays = delays;
        Some(self)
    }

    /// Returns true when a publication can outlive the current tag.
    pub fn has_delays(&self) -> bool {
        !self.delays.is_empty()
    }

    /// Local destinations and delays for one published port.
    pub fn delayed_outputs(
        &self,
        source: PortIndex,
    ) -> impl Iterator<Item = (PortIndex, u64)> + 'a {
        self.delays
            .iter()
            .filter_map(move |&(out, input, ns)| (out == source).then_some((input, ns)))
    }

    /// Tests exact backing identity for one descriptor and its policy companion.
    #[inline]
    pub fn same_backing(&self, other: &LocalScheduleView<'_>) -> bool {
        if let (Some(left), Some(right)) = (self.shared, other.shared) {
            if core::ptr::eq(left, right) {
                return true;
            }
        }
        self.same_tables(other)
    }

    /// Checks that both views share backing tables and specify equal capacities.
    fn same_tables(&self, other: &LocalScheduleView<'_>) -> bool {
        core::ptr::eq(self.delays, other.delays)
            && self.enclave.same_backing(&other.enclave)
            && match (self.routes, other.routes) {
                (None, None) => true,
                (Some(left), Some(right)) => left.same_backing(right),
                _ => false,
            }
            && self.local.capacities == other.local.capacities
            && core::ptr::eq(
                self.local.reactions.as_slice(),
                other.local.reactions.as_slice(),
            )
            && core::ptr::eq(
                self.local.action_dependants.as_slice(),
                other.local.action_dependants.as_slice(),
            )
            && core::ptr::eq(
                self.local.reaction_dependants.as_slice(),
                other.local.reaction_dependants.as_slice(),
            )
            && core::ptr::eq(self.local.dependants, other.local.dependants)
    }

    /// Borrows this immutable view as a shared validation identity.
    ///
    /// Views from the same source compare their shared identity before inspecting individual table pointers.
    /// The source must outlive the returned view. Reborrowing preserves the shared identity.
    /// Independently constructed views retain exact descriptor and policy comparisons.
    pub fn shared(&'a self) -> Self {
        Self {
            enclave: self.enclave.reborrow(),
            local: self.local,
            shared: self.shared.or(Some(self)),
            delays: self.delays,
            routes: self.routes,
        }
    }
    /// Reborrows the same inseparable checked descriptor, companion, and shared identity.
    pub fn reborrow(&self) -> Self {
        Self {
            enclave: self.enclave.reborrow(),
            local: self.local,
            shared: self.shared,
            delays: self.delays,
            routes: self.routes,
        }
    }
    /// Returns the checked descriptor paired at construction.
    pub const fn enclave(&self) -> &EnclaveImageView<'a> {
        &self.enclave
    }
    /// Returns its checked policy companion.
    pub const fn local(&self) -> &LocalScheduleImage<'a> {
        &self.local
    }
    /// Total dispatch order among eligible reactions.
    pub fn reaction_order(&self, reaction: ReactionIndex) -> ((u32, u32), ReactionIndex) {
        let rank = self.local.reactions[reaction].rank(&self.enclave.reactions()[reaction]);
        (rank, reaction)
    }

    /// Returns the affected reactors for an action.
    pub fn action_dependants(&self, action: ActionIndex) -> &'a [ReactorIndex] {
        let r = self.local.action_dependants[action];
        &self.local.dependants[r.start() as usize..(r.start() as usize + r.len() as usize)]
    }
    /// Returns the affected reactors for a reaction.
    pub fn reaction_dependants(&self, reaction: ReactionIndex) -> &'a [ReactorIndex] {
        let r = self.local.reaction_dependants[reaction];
        &self.local.dependants[r.start() as usize..(r.start() as usize + r.len() as usize)]
    }

    /// Attaches route dependencies after checking table shape and references.
    ///
    /// The caller supplies complete dependency sets for this view's canonical Enclave.
    /// Validation checks table structure and referenced keys.
    /// It does not recompute dependencies or prove that the tables came from this Enclave's compiler output.
    pub fn with_routes(
        mut self,
        routes: LocalRouteScheduleImage<'a>,
    ) -> Result<Self, ImageValidationError<'a>> {
        if routes.routes.len() != self.enclave.routes().len() {
            return Err(ImageValidationError::LocalTableLength {
                table: "route dependencies",
                actual: routes.routes.len(),
                expected: self.enclave.routes().len(),
            });
        }
        for (key, row) in routes.routes.iter() {
            if let Some(source) = row.local_source {
                let local = &self.enclave.routes()[key];
                let valid = self.enclave.routes().get(source).is_some_and(|peer| {
                    local.direction() == RouteDirection::Inbound
                        && peer.direction() == RouteDirection::Outbound
                        && local.timing_domain() == TimingDomain::Logical
                        && peer.timing_domain() == TimingDomain::Logical
                        && peer.boundary() == local.boundary()
                        && peer.delay_nanos() == local.delay_nanos()
                });
                if !valid {
                    return Err(ImageValidationError::OwnershipMismatch {
                        table: "route dependencies",
                        index: key.as_u32(),
                        field: "local_source",
                    });
                }
            }
            macro_rules! check {
                ($field:ident, $domain:ident) => {{
                    let range = row.$field;
                    let values =
                        range
                            .get(routes.$field)
                            .ok_or(ImageValidationError::RangeOutOfBounds {
                                table: "route dependencies",
                                index: key.as_u32(),
                                field: stringify!($field),
                                target: stringify!($field),
                                start: range.start() as usize,
                                len: range.len() as usize,
                            })?;
                    for (position, value) in values.iter().enumerate() {
                        if self.enclave.$domain().get(*value).is_none() {
                            return Err(ImageValidationError::ReferenceOutOfBounds {
                                table: "route dependencies",
                                index: key.as_u32(),
                                field: stringify!($field),
                                target: stringify!($domain),
                                referenced: value.as_u32(),
                            });
                        }
                        if position > 0 && values[position - 1] >= *value {
                            return Err(if values[position - 1] == *value {
                                ImageValidationError::DuplicateEntry {
                                    table: "route dependencies",
                                    index: key.as_u32(),
                                }
                            } else {
                                ImageValidationError::EntriesNotSorted {
                                    table: "route dependencies",
                                    index: key.as_u32(),
                                }
                            });
                        }
                    }
                    values
                }};
            }
            check!(actions, actions);
            check!(reactions, reactions);
            check!(reactors, reactors);
            for upstream in check!(upstream, routes) {
                if self.enclave.routes()[*upstream].direction() != RouteDirection::Inbound {
                    return Err(ImageValidationError::OwnershipMismatch {
                        table: "route dependencies",
                        index: key.as_u32(),
                        field: "upstream",
                    });
                }
            }
        }
        self.routes = Some(routes);
        self.shared = None;
        Ok(self)
    }

    /// Returns the checked route companion, when supplied.
    pub fn route_schedule(&self) -> Option<&LocalRouteScheduleImage<'a>> {
        self.routes.as_ref()
    }

    /// Borrows the route tables that preparation requires for endpoint queries.
    fn prepared_routes(&self) -> &LocalRouteScheduleImage<'a> {
        self.routes
            .as_ref()
            .expect("prepared routes have a companion")
    }

    /// Returns compiler-projected inbound causes of an outbound endpoint.
    pub fn route_upstream(&self, route: RouteIndex) -> &'a [RouteIndex] {
        let rows = self.prepared_routes();
        rows.routes[route].upstream.get(rows.upstream).unwrap()
    }

    /// Returns canonical route-dependent reactions or outbound producers.
    pub fn route_reactions(&self, route: RouteIndex) -> &'a [ReactionIndex] {
        let rows = self.prepared_routes();
        rows.routes[route].reactions.get(rows.reactions).unwrap()
    }

    /// Returns outbound action producers.
    pub fn route_actions(&self, route: RouteIndex) -> &'a [ActionIndex] {
        let rows = self.prepared_routes();
        rows.routes[route].actions.get(rows.actions).unwrap()
    }

    /// Returns the reactors that depend on this route.
    pub fn route_reactors(&self, route: RouteIndex) -> &'a [ReactorIndex] {
        let rows = self.prepared_routes();
        rows.routes[route].reactors.get(rows.reactors).unwrap()
    }
}
