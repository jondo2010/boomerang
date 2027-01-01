//! Versioned reference graph evidence. The stream digests remain independent for comparison.
use super::*;
use boomerang_identity::{ComponentInstanceId, StablePath};
use std::collections::BTreeSet;

/// V1 stable identities in canonical path form. Durations use nanoseconds.
#[derive(Facet)]
struct Graph {
    /// Application before deployment selection.
    application: String,
    /// Declared roots with contract name and revision.
    contracts: Vec<(String, String, u64)>,
    /// Installed roots.
    roots: Vec<String>,
    /// Installed components and their concrete implementations.
    implementations: Vec<(String, String)>,
    /// Publication, delivery and transfer delay. Root names follow from the paths.
    links: Vec<(String, String, Option<u128>)>,
    /// Input, output and ordered delay bounds.
    relations: Vec<(String, String, Vec<u128>)>,
}

/// Optional evidence for an execution. Storage adapters preserve this alongside completion.
#[derive(Facet)]
pub struct DependencyEvidence {
    /// Revision independent of the logical event envelope.
    version: u8,
    /// Implementation-specific reference graph.
    graph: Graph,
    /// Domain-separated digest of the manifest, graph and execution completion.
    digest: Vec<u8>,
}

/// Identify the top-level component in a canonical path.
fn root(path: &StablePath) -> Result<ComponentInstanceId> {
    Ok(ComponentInstanceId::from_path(StablePath::from_segments(
        path.segments()[..1].to_vec(),
    )?))
}

/// Convert a nanosecond count without truncation.
fn duration(value: u128) -> Result<Duration> {
    Ok(Duration::new(
        (value / 1_000_000_000).try_into()?,
        (value % 1_000_000_000) as u32,
    ))
}

impl Graph {
    /// Encode only stable identities. Do not serialize runtime indices.
    fn new(summary: &DependencySummary) -> Self {
        Self {
            application: summary.application.to_string(),
            contracts: summary
                .contracts
                .iter()
                .map(|(id, (name, version))| (id.to_string(), name.clone(), *version))
                .collect(),
            roots: summary.roots.iter().map(ToString::to_string).collect(),
            implementations: summary
                .implementations
                .iter()
                .map(|(id, implementation)| (id.to_string(), implementation.to_string()))
                .collect(),
            links: summary
                .links
                .iter()
                .map(|link| {
                    (
                        link.publication.to_string(),
                        link.delivery.to_string(),
                        link.delay.map(|d| d.as_nanos()),
                    )
                })
                .collect(),
            relations: summary
                .relations
                .iter()
                .map(|path| {
                    (
                        path.source.to_string(),
                        path.target.to_string(),
                        path.delays.iter().map(Duration::as_nanos).collect(),
                    )
                })
                .collect(),
        }
    }

    /// Reconstruct typed identities without silently dropping duplicates.
    fn restore(self) -> Result<DependencySummary> {
        let mut summary = DependencySummary {
            application: self.application.parse()?,
            contracts: BTreeMap::new(),
            roots: BTreeSet::new(),
            implementations: BTreeMap::new(),
            links: vec![],
            relations: vec![],
        };
        for (id, name, version) in self.contracts {
            ensure!(
                summary
                    .contracts
                    .insert(id.parse()?, (name, version))
                    .is_none(),
                "duplicate dependency contract"
            );
        }
        for id in self.roots {
            ensure!(
                summary.roots.insert(id.parse()?),
                "duplicate dependency root"
            );
        }
        for (id, implementation) in self.implementations {
            ensure!(
                summary
                    .implementations
                    .insert(id.parse()?, implementation.parse()?)
                    .is_none(),
                "duplicate dependency implementation"
            );
        }
        for (source, target, delay) in self.links {
            let publication = PortId::new(source)?;
            let delivery = PortId::new(target)?;
            summary.links.push(RootLink {
                from: root(publication.path())?,
                to: root(delivery.path())?,
                publication,
                delivery,
                delay: delay.map(duration).transpose()?,
            });
        }
        for (source, target, steps) in self.relations {
            summary.relations.push(DependencyPath {
                source: source.parse()?,
                target: target.parse()?,
                delays: steps.into_iter().map(duration).collect::<Result<_>>()?,
            });
        }
        Ok(summary)
    }
}

/// Check declarations and endpoint roles before accepting a reference graph.
fn check<'a>(
    summary: &DependencySummary,
    channels: impl Iterator<Item = (&'a ObservationPoint, &'a str, u64)>,
) -> Result<()> {
    for (id, (name, _)) in &summary.contracts {
        ensure!(
            id.path().segments().len() == 1 && !name.is_empty(),
            "invalid dependency contract at {id}"
        );
    }
    for id in &summary.roots {
        ensure!(
            summary.contracts.contains_key(id) && summary.implementations.contains_key(id),
            "missing dependency identity for {id}"
        );
    }
    for id in summary.implementations.keys() {
        ensure!(
            summary.roots.contains(&root(id.path())?),
            "implementation outside reference roots at {id}"
        );
    }
    let mut inputs = BTreeSet::new();
    let mut outputs = BTreeSet::new();
    for link in &summary.links {
        ensure!(
            summary.contracts.contains_key(&link.from)
                && summary.contracts.contains_key(&link.to)
                && root(link.publication.path())? == link.from
                && root(link.delivery.path())? == link.to
                && inputs.insert(&link.delivery),
            "invalid or duplicate dependency link at {}",
            link.delivery
        );
        outputs.insert(&link.publication);
    }
    ensure!(
        inputs.is_disjoint(&outputs),
        "contradictory dependency port roles"
    );
    for (point, contract, revision) in channels {
        ensure!(
            match point {
                ObservationPoint::Publication(port) => !inputs.contains(port),
                ObservationPoint::Delivery(port) => !outputs.contains(port),
            },
            "incompatible dependency direction at {point}"
        );
        let id = root(point.port().path())?;
        ensure!(
            summary.roots.contains(&id)
                && summary
                    .contracts
                    .get(&id)
                    .is_some_and(|(name, version)| name == contract && *version == revision),
            "incompatible dependency contract at {point}"
        );
    }
    let mut pairs = BTreeSet::new();
    for path in &summary.relations {
        let id = root(path.source.path())?;
        ensure!(
            summary.roots.contains(&id)
                && root(path.target.path())? == id
                && inputs.contains(&path.source)
                && outputs.contains(&path.target)
                && pairs.insert((&path.source, &path.target)),
            "invalid or duplicate dependency relation at {}",
            path.source
        );
        path.minimum_arrival(Tag::ZERO)?;
    }
    Ok(())
}

impl DependencyEvidence {
    /// Bind the implementation selection to the complete logical recording.
    fn digest(&self, manifest: blake3::Hash, end: &Completion) -> Result<Vec<u8>> {
        let mut hash = blake3::Hasher::new_derive_key("boomerang.replay.dependencies.v1");
        hash.update(manifest.as_bytes());
        hash.update(blake3::hash(&encode(&self.graph)?).as_bytes());
        hash.update(blake3::hash(&end.encode()?).as_bytes());
        Ok(hash.finalize().as_bytes().to_vec())
    }

    /// Create evidence only after all stream digests are final.
    pub(super) fn new(
        summary: &DependencySummary,
        export: &Export<'_>,
        end: &Completion,
    ) -> Result<Self> {
        Self::from_history(summary, export.history, &export.manifest, end)
    }

    /// Bind the resolved graph to a streaming recording after all channel summaries are final.
    pub(crate) fn from_history(
        summary: &DependencySummary,
        history: &Recording,
        manifest: &Manifest,
        end: &Completion,
    ) -> Result<Self> {
        check(
            summary,
            history
                .index
                .keys()
                .zip(&manifest.streams)
                .map(|(point, channel)| (point, channel.contract.as_str(), channel.version)),
        )?;
        let mut evidence = Self {
            version: 1,
            graph: Graph::new(summary),
            digest: vec![],
        };
        evidence.digest = evidence.digest(blake3::hash(&manifest.encode()?), end)?;
        Ok(evidence)
    }

    /// Verify this attachment against the same manifest and final evidence as the events.
    pub(super) fn verify(
        self,
        validation: &Validation,
        completion: &FinalEvidence,
    ) -> Result<DependencySummary> {
        let FinalEvidence::Execution(end) = completion else {
            anyhow::bail!("scenario cannot have dependencies");
        };
        ensure!(self.version == 1, "incompatible dependency version");
        ensure!(
            self.digest == self.digest(validation.manifest_digest, end)?,
            "mismatched dependency evidence"
        );
        let summary = self.graph.restore()?;
        check(
            &summary,
            validation
                .index
                .keys()
                .zip(&validation.contracts)
                .map(|(point, (name, version))| (point, name.as_str(), *version)),
        )?;
        Ok(summary)
    }
}
