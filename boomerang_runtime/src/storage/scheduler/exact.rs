//! Fixed scheduler storage for compiler-sized domains.

use super::*;

/// Readiness storage selected by the compiler for an exact-sized scheduler.
pub trait ReadinessIndex {
    /// Selects ranked dispatch for this storage type.
    const RANKED: bool;

    /// Checks the precomputed order before the machine consumes this index.
    fn matches(&self, schedule: &LocalScheduleView<'_>) -> bool;

    /// Adds a reaction to the ranked index.
    fn insert(&mut self, reaction: ReactionIndex);

    /// Takes the earliest pending reaction.
    fn pop(&mut self) -> Option<ReactionIndex>;
}

impl ReadinessIndex for () {
    const RANKED: bool = false;

    fn matches(&self, _: &LocalScheduleView<'_>) -> bool {
        true
    }

    fn insert(&mut self, _: ReactionIndex) {
        unreachable!("ranked readiness storage is unavailable")
    }

    fn pop(&mut self) -> Option<ReactionIndex> {
        unreachable!("ranked readiness storage is unavailable")
    }
}

impl<const R: usize, const W: usize> ReadinessIndex for RankedReady<R, W> {
    const RANKED: bool = true;

    fn matches(&self, schedule: &LocalScheduleView<'_>) -> bool {
        if schedule.enclave().reactions().len() != R || W != R.div_ceil(usize::BITS as usize) {
            return false;
        }
        let mut previous = None;
        for (rank, &reaction) in self.reactions.iter().enumerate() {
            if self.ranks.get(reaction.as_u32() as usize) != Some(&(rank as u32)) {
                return false;
            }
            let order = schedule.reaction_order(reaction);
            if previous.is_some_and(|last| last >= order) {
                return false;
            }
            previous = Some(order);
        }
        true
    }

    fn insert(&mut self, reaction: ReactionIndex) {
        RankedReady::insert(self, reaction);
    }

    fn pop(&mut self) -> Option<ReactionIndex> {
        RankedReady::pop(self)
    }
}

/// Canonical arrays with independent domain lengths, queue capacities, and invocation lanes.
/// Admission slots live in the admission gate.
pub struct ExactSchedulerStorage<
    Ready,
    const REACTORS: usize,
    const ACTIONS: usize,
    const PORTS: usize,
    const MODES: usize,
    const SCOPES: usize,
    const REACTIONS: usize,
    const EVENTS: usize,
    const COMMANDS: usize,
    const ADMISSIONS: usize,
    const LANES: usize,
    const PORT_WORDS: usize,
> {
    /// Active invocations and mode selections by reactor.
    reactors: [ReactorState; REACTORS],
    /// Current input state for each action.
    actions: [ActionState; ACTIONS],
    /// Current payload handle for each port.
    ports: [PortState; PORTS],
    /// Entry history for each declared mode.
    modes: [ModeState; MODES],
    /// Activation and suspension state for each scope.
    scopes: [ScopeState; SCOPES],
    /// Readiness and lifecycle flags for each reaction.
    reactions: [ReactionState; REACTIONS],
    /// Outstanding callback state by execution lane.
    invocations: [InvocationSlot; LANES],
    /// Pending events in scheduler order.
    events: EventHeap<EVENTS>,
    /// Effect plans and commands awaiting publication.
    commands: Journal<COMMANDS>,
    /// Readiness index selected for this schedule.
    ready: Ready,
    /// Ports that need cleanup at the end of the tag.
    current_ports: CurrentPortIndex<PORT_WORDS>,
}

impl<
        Ready,
        const R: usize,
        const A: usize,
        const P: usize,
        const M: usize,
        const S: usize,
        const X: usize,
        const E: usize,
        const C: usize,
        const N: usize,
        const B: usize,
        const W: usize,
    > ExactSchedulerStorage<Ready, R, A, P, M, S, X, E, C, N, B, W>
{
    /// Initializes canonical state from the compiled reactor declarations.
    pub fn new(reactors: &[ReactorImage], ready: Ready) -> Result<Self, ExecutionError> {
        if reactors.len() != R || W != P.div_ceil(usize::BITS as usize) {
            return Err(ExecutionError::Capacity {
                resource: "exact scheduler storage",
            });
        }
        Ok(Self {
            reactors: core::array::from_fn(|i| ReactorState {
                mode: reactors[i].initial_mode(),
                ..Default::default()
            }),
            actions: core::array::from_fn(|_| Default::default()),
            ports: core::array::from_fn(|_| Default::default()),
            modes: core::array::from_fn(|_| Default::default()),
            scopes: core::array::from_fn(|_| Default::default()),
            reactions: core::array::from_fn(|_| Default::default()),
            invocations: [Default::default(); B],
            events: Default::default(),
            commands: Default::default(),
            ready,
            current_ports: Default::default(),
        })
    }
}

impl<
        Ready: ReadinessIndex,
        const R: usize,
        const A: usize,
        const P: usize,
        const M: usize,
        const S: usize,
        const X: usize,
        const E: usize,
        const C: usize,
        const N: usize,
        const B: usize,
        const W: usize,
    > SchedulerStorage for ExactSchedulerStorage<Ready, R, A, P, M, S, X, E, C, N, B, W>
{
    type Events = EventHeap<E>;
    type Commands = Journal<C>;
    const SINGLE_LANE: bool = B == 1;
    const RANKED_READY: bool = Ready::RANKED;

    fn ranked_ready_matches(&self, schedule: &LocalScheduleView<'_>) -> bool {
        self.ready.matches(schedule)
    }

    fn insert_ranked_ready(&mut self, reaction: ReactionIndex) {
        self.ready.insert(reaction)
    }

    fn pop_ranked_ready(&mut self) -> Option<ReactionIndex> {
        self.ready.pop()
    }

    fn mark_current_port(&mut self, port: PortIndex) {
        self.current_ports.insert(port);
    }

    fn next_cleanup_port(&mut self, _: &mut tinymap::Keys<PortIndex>) -> Option<PortIndex> {
        self.current_ports.pop()
    }

    fn shape(&self) -> StorageShape {
        StorageShape {
            reactors: R,
            actions: A,
            modes: M,
            scopes: S,
            reactions: X,
            events: E,
            commands: C,
            admissions: N,
            active_invocations: B,
        }
    }

    fn parts(&mut self) -> StorageParts<'_, Self::Events, Self::Commands> {
        StorageParts {
            reactors: TinyMapMut::from_slice(&mut self.reactors),
            actions: TinyMapMut::from_slice(&mut self.actions),
            ports: TinyMapMut::from_slice(&mut self.ports),
            modes: TinyMapMut::from_slice(&mut self.modes),
            scopes: TinyMapMut::from_slice(&mut self.scopes),
            reactions: TinyMapMut::from_slice(&mut self.reactions),
            invocations: TinyMapMut::from_slice(&mut self.invocations),
            events: &mut self.events,
            commands: &mut self.commands,
        }
    }

    fn invocation_values(&self) -> TinyMapRef<'_, BatchSlot, InvocationSlot> {
        TinyMapRef::from_slice(&self.invocations)
    }

    fn action_values(&self) -> TinyMapRef<'_, ActionIndex, ActionState> {
        TinyMapRef::from_slice(&self.actions)
    }

    fn port_values(&self) -> TinyMapRef<'_, PortIndex, PortState> {
        TinyMapRef::from_slice(&self.ports)
    }

    fn reactor_values(&self) -> TinyMapRef<'_, ReactorIndex, ReactorState> {
        TinyMapRef::from_slice(&self.reactors)
    }
}
