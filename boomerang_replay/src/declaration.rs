//! Bind canonical codecs to declaration-local observations.
use super::*;
use boomerang_codec::{decode, encode, encode_bounded, schema, Schema};
use boomerang_identity::StablePathSegment;
use std::sync::Mutex;

/// Opt in to canonical payload encoding. The facade derive supplies this marker.
pub trait PersistentPayload: facet::Facet<'static> {}
impl PersistentPayload for u32 {}
impl PersistentPayload for String {}

/// Pure, versioned representation of an accepted publication.
pub trait Projection<T>: PersistentPayload + Clone + Send + Sync + 'static {
    /// Stable semantic key including the conversion revision.
    const KEY: &'static str;
    /// Derive evidence from the original immutable publication.
    fn project(value: &T) -> Self;
}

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
    /// Evidence type for a projected publication.
    projection: Option<TypeId>,
    /// Compute the effective schema at preflight or storage time.
    pub schema: fn() -> Result<Schema>,
    /// Encode an event value from the typed vector.
    pub encode: fn(&dyn Any) -> Result<Vec<u8>>,
    /// Encode a stream event within its byte budget.
    pub encode_bounded: fn(&dyn Any, usize) -> Result<Vec<u8>>,
    /// Decode exactly one canonical payload.
    pub decode: fn(&[u8]) -> Result<Box<dyn Any>>,
    /// Decode a transferable value without cloning its collections.
    pub transfer: fn(&[u8]) -> Result<Box<dyn Any + Send + Sync>>,
    /// Reserve queue space before decoding this occurrence.
    pub decoded_bytes: fn(&[u8]) -> Result<usize>,
    /// Construct a typed event vector.
    pub(super) empty: fn() -> Box<dyn History>,
}

impl PayloadCodec {
    /// Encode either a fresh publication or already decoded evidence.
    fn projected<T: 'static, E: Projection<T>>() -> Self {
        Self {
            ty: TypeId::of::<T>(),
            projection: Some(TypeId::of::<E>()),
            encode: |v| match v.downcast_ref::<E>() {
                Some(e) => encode(e),
                None => encode(&E::project(
                    v.downcast_ref::<T>().context("wrong projection source")?,
                )),
            },
            encode_bounded: |v, n| {
                encode_bounded(
                    &E::project(v.downcast_ref::<T>().context("wrong projection source")?),
                    n,
                )
            },
            ..Self::of::<E>()
        }
    }
    /// Bind functions without evaluating the schema.
    pub fn of<T: PersistentPayload + Clone + Send + Sync + 'static>() -> Self {
        Self {
            projection: None,
            ty: TypeId::of::<T>(),
            schema: schema::<T>,
            encode: |v| encode(v.downcast_ref::<T>().context("wrong persistence payload")?),
            encode_bounded: |v, limit| {
                encode_bounded(
                    v.downcast_ref::<T>().context("wrong persistence payload")?,
                    limit,
                )
            },
            transfer: |bytes| Ok(Box::new(decode::<T>(bytes)?)),
            decoded_bytes: boomerang_codec::decoded_bytes::<T>,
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
    /// Concrete operations for static fields, evaluated only for an active stream.
    fields: BTreeMap<ObservationPoint, Field>,
    /// Conflicting selectors disable import at that point.
    points: Mutex<BTreeMap<ObservationPoint, Option<Binding>>>,
}

/// Deferred codec lookup for one declared port.
struct Field {
    /// Rust payload type and stable key.
    payload: (TypeId, &'static str),
    /// Obtain the optional codec without requiring serialization on local types.
    codec: fn() -> Option<PayloadCodec>,
}

impl Streams {
    /// Register an interface field without constructing its codec or history.
    pub fn field(
        &mut self,
        point: ObservationPoint,
        ty: TypeId,
        key: &'static str,
        codec: fn() -> Option<PayloadCodec>,
    ) {
        self.1.fields.insert(
            point,
            Field {
                payload: (ty, key),
                codec,
            },
        );
    }

    /// Identify the published contract of a root or a nested observation.
    fn contract(&self, point: &ObservationPoint) -> Option<(&'static str, u64)> {
        let StablePathSegment::Name(name) = point.port().path().segments().first()? else {
            return None;
        };
        self.1.roots.get(name.as_ref()).copied()
    }

    /// Associate a declared root with its explicit contract.
    pub fn root(&mut self, path: &str, contract: (&'static str, u64)) {
        self.1.roots.insert(path.into(), contract);
    }

    /// Register one conversion for a publication before the declaration is sealed.
    pub fn project<T: 'static, E: Projection<T>>(
        &mut self,
        point: ObservationPoint,
    ) -> Result<Stream<T>> {
        ensure!(
            matches!(point, ObservationPoint::Publication(_))
                && TypeId::of::<T>() != TypeId::of::<E>(),
            "invalid projection at {point}"
        );
        if let Some(field) = self.1.fields.get(&point) {
            ensure!(
                field.payload.0 == TypeId::of::<T>(),
                "wrong projection type at {point}"
            );
        }
        ensure!(
            !self
                .1
                .points
                .get_mut()
                .map_err(|_| anyhow::anyhow!("declaration lock failed"))?
                .contains_key(&point),
            "duplicate publication at {point}"
        );
        self.declare(point, E::KEY, PayloadCodec::projected::<T, E>())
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
        if let Some(contract) = self.contract(&stream.point) {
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
                        b.codec.ty != codec.ty
                            || b.codec.projection != codec.projection
                            || b.key != key
                            || b.contract != contract
                    }) {
                        *old = None;
                    }
                })
                .or_insert(Some(binding));
            stream.binding = Some(binding);
        }
        Ok(stream)
    }

    /// Reject unsupported wire representations before startup.
    pub(super) fn capture_binding(&self, point: &ObservationPoint) -> Result<Binding> {
        let binding = self.binding(point)?;
        (binding.codec.schema)()
            .with_context(|| format!("unsupported persistent payload at {point}"))?;
        Ok(binding)
    }

    /// Mode observations bind against reactor declarations instead of port fields.
    pub fn is_mode(&self, point: &ObservationPoint) -> bool {
        self.binding(point)
            .is_ok_and(|binding| binding.key == "boomerang/mode/v1")
    }
    /// Resolve an exact role and port against this owner's declarations.
    pub(super) fn binding(&self, point: &ObservationPoint) -> Result<Binding> {
        if let Some(binding) = self
            .1
            .points
            .lock()
            .map_err(|_| anyhow::anyhow!("declaration lock failed"))?
            .get(point)
        {
            return binding.with_context(|| format!("ambiguous persistent binding at {point}"));
        }
        if let Some(field) = self.1.fields.get(point) {
            let contract = self
                .contract(point)
                .with_context(|| format!("missing persistent root contract at {point}"))?;
            let codec = (field.codec)()
                .with_context(|| format!("unsupported persistent payload at {point}"))?;
            ensure!(codec.ty == field.payload.0, "wrong codec at {point}");
            return Ok(Binding {
                contract,
                key: field.payload.1,
                codec,
            });
        }
        anyhow::bail!("missing persistent binding at {point}")
    }
}
