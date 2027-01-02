//! Implementation-specific evidence independent of scheduler images and capture choices.
use super::*;
use boomerang_identity::{ApplicationId, ComponentInstanceId, ImplementationId};
use std::{collections::BTreeSet, time::Duration};

/// A declared connection. Membership in the executed roots determines its actual use.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct RootLink {
    /// Producer root.
    pub from: ComponentInstanceId,
    /// Consumer root.
    pub to: ComponentInstanceId,
    /// Output before connection delay.
    pub publication: PortId,
    /// Input after connection delay.
    pub delivery: PortId,
    /// Guaranteed logical transfer delay. None preserves the publication tag.
    pub delay: Option<Duration>,
}

/// Potential influence between stable endpoints in traversal order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DependencyPath {
    /// Origin of the potential influence.
    pub source: PortId,
    /// Endpoint that can observe the influence.
    pub target: PortId,
    /// Ordered scheduler delays. An explicit zero advances a microstep.
    pub delays: Vec<Duration>,
}

impl DependencyPath {
    /// Return the publication that must precede this delivery at the same tag.
    /// An explicit zero delay advances the microstep and removes this prerequisite.
    pub fn prerequisite_for(&self, delivery: &PortId) -> Option<&PortId> {
        (&self.target == delivery && self.delays.is_empty()).then_some(&self.source)
    }

    /// Earliest possible arrival, including any microsteps after the last positive delay.
    pub fn minimum_arrival(&self, publication: Tag) -> Result<Tag> {
        Ok(self
            .delays
            .iter()
            .copied()
            .try_fold(publication, Tag::checked_delay)?)
    }
}

/// Stable evidence for one expanded reference. No executable bindings survive capture.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DependencySummary {
    /// Declared application identity.
    pub application: ApplicationId,
    /// Root contract names and versions, including replaced providers.
    pub contracts: BTreeMap<ComponentInstanceId, (String, u64)>,
    /// Declared roots installed in this execution.
    pub roots: BTreeSet<ComponentInstanceId>,
    /// Concrete implementations, including installed descendants.
    pub implementations: BTreeMap<ComponentInstanceId, ImplementationId>,
    /// Original root connections, before selection.
    pub links: Vec<RootLink>,
    /// Input-to-output dependencies inside the installed roots.
    pub relations: Vec<DependencyPath>,
}

impl DependencySummary {
    /// Original inputs supplied by recorded providers in this execution.
    pub fn substitutions(&self) -> impl Iterator<Item = &RootLink> {
        self.links
            .iter()
            .filter(|link| !self.roots.contains(&link.from) && self.roots.contains(&link.to))
    }

    /// Find the earliest possible influence for each publication and returning delivery.
    /// Stop at re-entry. A recorded provider has no edge from its former producer.
    pub fn feedback(
        &self,
        selected: &BTreeSet<ComponentInstanceId>,
    ) -> Result<Vec<DependencyPath>> {
        ensure!(
            selected.is_subset(&self.roots),
            "capture or replay root absent from reference deployment"
        );
        let mut outgoing = BTreeSet::new();
        let mut incoming = BTreeSet::new();
        let mut edges = BTreeMap::<_, Vec<_>>::new();
        for link in &self.links {
            if !self.roots.contains(&link.from) || !self.roots.contains(&link.to) {
                continue;
            }
            match (selected.contains(&link.from), selected.contains(&link.to)) {
                (true, true) => continue,
                (true, false) => {
                    outgoing.insert(&link.publication);
                }
                (false, true) => {
                    incoming.insert(&link.delivery);
                }
                _ => {}
            }
            edges
                .entry(&link.publication)
                .or_default()
                .push((&link.delivery, link.delay.as_slice()));
        }
        for relation in &self.relations {
            edges
                .entry(&relation.source)
                .or_default()
                .push((&relation.target, relation.delays.as_slice()));
        }
        let mut paths = Vec::new();
        for source in outgoing {
            // Every step is monotone. Settle each endpoint once per publication, even on cycles.
            let mut pending = BTreeSet::from([(Tag::ZERO, source, Vec::new())]);
            let mut visited = BTreeSet::new();
            while let Some((tag, node, delays)) = pending.pop_first() {
                if !visited.insert(node) {
                    continue;
                }
                if incoming.contains(node) {
                    paths.push(DependencyPath {
                        source: source.clone(),
                        target: node.clone(),
                        delays,
                    });
                    continue;
                }
                for &(next, steps) in edges.get(node).into_iter().flatten() {
                    if !visited.contains(next) {
                        let arrival = steps.iter().copied().try_fold(tag, Tag::checked_delay)?;
                        let mut path = delays.clone();
                        path.extend_from_slice(steps);
                        pending.insert((arrival, next, path));
                    }
                }
            }
        }
        Ok(paths)
    }
}

impl Recording {
    /// Reference deployment evidence, if supplied by the compiler or recording format.
    pub fn dependencies(&self) -> Option<&DependencySummary> {
        self.dependencies.as_deref()
    }

    /// Resolve feedback paths for the selected roots against the full declared graph.
    ///
    /// Execution recordings must establish the original wiring and provider selection.
    /// A scenario has no prior execution. Assume immediate influence through excluded roots.
    pub fn replay_paths(
        &self,
        application: ApplicationId,
        contracts: BTreeMap<ComponentInstanceId, (String, u64)>,
        mut links: Vec<RootLink>,
        selected: &BTreeSet<ComponentInstanceId>,
    ) -> Result<Vec<DependencyPath>> {
        if let Some(summary) = self.dependencies() {
            // Compare every connection, including repeated endpoints and explicit zero delays.
            let mut recorded: Vec<_> = summary.links.iter().collect();
            recorded.sort_unstable();
            links.sort_unstable();
            ensure!(
                summary.application == application
                    && summary.contracts == contracts
                    && recorded.into_iter().eq(&links),
                "reference dependencies do not match the application, contracts or connections"
            );
            #[cfg(feature = "hosted-tracing")]
            if tracing::enabled!(target: "boomerang::replay", tracing::Level::DEBUG) {
                tracing::debug!(target: "boomerang::replay", "Use compiler delay bounds from the reference deployment. Zero delay advances one microstep");
                for link in summary.substitutions() {
                    tracing::debug!(target: "boomerang::replay", delivery = %link.delivery, excluded = %link.from,
                        "Reference used a recorded provider. Ignore paths through its former producer");
                }
            }
            return summary.feedback(selected);
        }
        if self.scenario_horizon().is_none() {
            for edge in &links {
                if !selected.contains(&edge.from) && selected.contains(&edge.to) {
                    ensure!(
                        self.index
                            .contains_key(&ObservationPoint::Delivery(edge.delivery.clone())),
                        "missing recorded delivery at {}",
                        edge.delivery
                    );
                }
            }
            anyhow::bail!("missing reference dependencies for isolated replay. The recording cannot establish delivery order");
        }
        #[cfg(feature = "hosted-tracing")]
        tracing::debug!(target: "boomerang::replay", "Authored scenario. Assume immediate influence through every excluded root");
        for link in &mut links {
            link.delay = None;
        }
        let mut relations = vec![];
        for input in &links {
            if !selected.contains(&input.to) {
                for output in links.iter().filter(|e| e.from == input.to) {
                    relations.push(DependencyPath {
                        source: input.delivery.clone(),
                        target: output.publication.clone(),
                        delays: vec![],
                    });
                }
            }
        }
        DependencySummary {
            application,
            roots: contracts.keys().cloned().collect(),
            contracts,
            implementations: Default::default(),
            links,
            relations,
        }
        .feedback(selected)
    }
}
