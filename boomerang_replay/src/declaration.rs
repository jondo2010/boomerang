//! Bind canonical codecs to declaration-local observations.
use super::*;
use boomerang_codec::{decode, encode, schema, Schema};
use boomerang_identity::StablePathSegment;
use std::sync::Mutex;

/// Opt in to canonical payload encoding. The facade derive supplies this marker.
pub trait PersistentPayload: facet::Facet<'static> {}
impl PersistentPayload for u32 {}

/// Read the stream declarations without constructing a deployment.
pub trait Declarations {
    /// Return the owner and its typed observations.
    fn declarations(&self) -> DeclarationView<'_>;
}

impl Declarations for Streams {
    fn declarations(&self) -> DeclarationView<'_> {
        DeclarationView(self)
    }
}

/// Read-only access to the receiving owner and its declared bindings.
pub struct DeclarationView<'a>(pub(crate) &'a Streams);

impl DeclarationView<'_> {
    /// Resolve the exact port and role within this declaration.
    pub fn binding(&self, point: &ObservationPoint) -> Result<Binding> {
        self.0.binding(point)
    }
}

/// Erased operations retain the concrete type from the declaration.
#[derive(Clone, Copy)]
pub struct PayloadCodec {
    /// Rust identity for detecting conflicting declarations within one process.
    pub(crate) ty: TypeId,
    /// Compute the effective schema only at the storage boundary.
    pub schema: fn() -> Result<Schema>,
    /// Encode an event value from the typed vector.
    pub encode: fn(&dyn Any) -> Result<Vec<u8>>,
    /// Decode exactly one canonical payload.
    pub decode: fn(&[u8]) -> Result<Box<dyn Any>>,
    /// Construct a typed event vector.
    pub(super) empty: fn() -> Box<dyn History>,
}

impl PayloadCodec {
    /// Bind functions without evaluating the schema.
    pub fn of<T: PersistentPayload + Clone + Send + Sync + 'static>() -> Self {
        Self {
            ty: TypeId::of::<T>(),
            schema: schema::<T>,
            encode: |v| encode(v.downcast_ref::<T>().context("wrong persistence payload")?),
            decode: |bytes| Ok(Box::new(decode::<T>(bytes)?)),
            empty: || Box::new(Arc::new(Vec::<RecordedEvent<T>>::new())),
        }
    }
}

/// Persistent identity and local adapter for a declared observation.
#[derive(Clone, Copy)]
pub struct Binding {
    /// Stable root contract and version.
    pub contract: (&'static str, u64),
    /// Semantic payload identity.
    pub key: &'static str,
    /// Typed operations for this declaration.
    pub codec: PayloadCodec,
}

/// Root contracts and unambiguous typed observations for one application.
#[derive(Default)]
pub(super) struct Registry {
    /// Only explicit contract identities qualify for persistence.
    roots: BTreeMap<String, (&'static str, u64)>,
    /// Conflicting selectors disable import at that point.
    points: Mutex<BTreeMap<ObservationPoint, Option<Binding>>>,
}

impl Streams {
    /// Associate a declared root with its explicit contract.
    pub fn root(&mut self, path: &str, contract: (&'static str, u64)) {
        self.1.roots.insert(path.into(), contract);
    }

    /// Add a typed observation before capture selection.
    pub fn declare<T: 'static>(
        &self,
        point: ObservationPoint,
        key: &'static str,
        codec: PayloadCodec,
    ) -> Result<Stream<T>> {
        ensure!(codec.ty == TypeId::of::<T>(), "wrong codec at {point}");
        let mut stream = self.stream(point);
        if let Some(StablePathSegment::Name(name)) = stream.point.port().path().segments().first() {
            if let Some(&contract) = self.1.roots.get(name.as_ref()) {
                let binding = Binding {
                    contract,
                    key,
                    codec,
                };
                self.1
                    .points
                    .lock()
                    .map_err(|_| anyhow::anyhow!("declaration lock failed"))?
                    .entry(stream.point.clone())
                    .and_modify(|old| {
                        if old.is_some_and(|b| {
                            b.codec.ty != codec.ty || b.key != key || b.contract != contract
                        }) {
                            *old = None;
                        }
                    })
                    .or_insert(Some(binding));
                stream.binding = Some(binding);
            }
        }
        Ok(stream)
    }

    /// Resolve an exact role and port against this owner's declarations.
    pub(super) fn binding(&self, point: &ObservationPoint) -> Result<Binding> {
        self.1
            .points
            .lock()
            .map_err(|_| anyhow::anyhow!("declaration lock failed"))?
            .get(point)
            .copied()
            .flatten()
            .with_context(|| format!("missing or ambiguous persistent binding at {point}"))
    }
}

impl<T> Stream<T> {
    /// Stable observation identity without the local owner token.
    pub fn point(&self) -> &ObservationPoint {
        &self.point
    }
}
