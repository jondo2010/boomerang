use crate::{DurationProxy, OptionalDurationProxy};
use anyhow::{bail, ensure, Result};
use facet_core::{taxon_bridge, Def, Facet, Field, Shape, Type, UserType};
use serde_json::{json, Value};
use std::time::Duration;
use taxon::{Kind, SchemaId, SchemaRef, VariantPayload};

/// Complete compatibility evidence for a hosted payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Schema {
    /// Resolved Taxon root identifier.
    pub id: u64,
    /// Versioned JSON with the root and all reachable definitions.
    pub description: Vec<u8>,
}

/// Resolve the effective field representations before computing structural IDs.
pub fn schema<T: Facet<'static>>() -> Result<Schema> {
    let batch = Batch::of::<T>()?;
    let resolved = taxon::resolve_ids(batch.nodes);
    let id = resolved[0].id.as_u64();
    let mut definitions = std::collections::BTreeMap::new();
    for node in resolved {
        let value = describe(&node.kind)?;
        if let Some(previous) = definitions.insert(node.id, value.clone()) {
            ensure!(previous == value, "conflicting Taxon definitions");
        }
    }
    let nodes: Vec<_> = definitions
        .into_iter()
        .map(|(id, v)| json!([id.to_string(), v]))
        .collect();
    Ok(Schema {
        id,
        description: serde_json::to_vec(&json!([
            "boomerang-schema",
            1,
            format!("{id:016x}"),
            nodes
        ]))?,
    })
}

// The bridge describes declared fields. Rebind each edge to its wire shape.
// Dense keys stay private to the decoder and Taxon resolution.
#[derive(Default)]
pub(crate) struct Batch {
    pub nodes: Vec<taxon::Schema>,
    pub layouts: Vec<ElementLayout>,
}

pub(crate) struct ElementLayout {
    pub size: usize,
    pub byte: bool,
    pub indirect: usize,
}

impl Batch {
    pub fn of<T: Facet<'static>>() -> Result<Self> {
        let mut batch = Self::default();
        batch.add(T::SHAPE, 0)?;
        Ok(batch)
    }

    fn add(&mut self, shape: &'static Shape, depth: usize) -> Result<SchemaRef> {
        ensure!(
            depth < 48 && self.nodes.len() < 4096,
            "payload schema too deep or large"
        );
        ensure!(
            !shape.has_any_proxy()
                && !shape.has_opaque_adapter()
                && !shape.is_untagged()
                && !shape.is_numeric(),
            "unsupported wire representation for {}",
            shape.type_identifier
        );
        // Pointer transparency applies to the wire only. A collection stores
        // the declared element and decoding can allocate each pointee.
        let mut layout = ElementLayout {
            indirect: 0,
            size: shape
                .layout
                .sized_layout()
                .map_err(|_| anyhow::anyhow!("unsized payload"))?
                .size(),
            byte: shape.is_type::<u8>() || shape.is_type::<i8>(),
        };
        let index = self.nodes.len();
        if let Def::Pointer(p) = shape.def {
            if let Some(inner) = p.pointee() {
                let reference = self.add(inner, depth + 1)?;
                // Include both Arc counters and the actual padding of this pointee.
                let pointee = inner
                    .layout
                    .sized_layout()
                    .map_err(|_| anyhow::anyhow!("unsized pointee"))?;
                let (allocation, _) = std::alloc::Layout::new::<[usize; 2]>().extend(pointee)?;
                layout.indirect = self.layouts[index]
                    .indirect
                    .checked_add(allocation.pad_to_align().size())
                    .ok_or_else(|| anyhow::anyhow!("pointee size overflow"))?;
                self.layouts[index] = layout;
                return Ok(reference);
            }
        }
        let mut node = taxon_bridge::schema_of(shape);
        node.id = SchemaId::from_raw(index.try_into()?);
        self.nodes.push(node.clone());
        self.layouts.push(layout);
        let next = depth + 1;
        match (&mut node.kind, shape.def, shape.ty) {
            (Kind::Primitive(_), _, _) => {}
            (Kind::List { element }, Def::List(list), _) => *element = self.add(list.t(), next)?,
            (Kind::Array { element, .. }, Def::Array(array), _) => {
                *element = self.add(array.t(), next)?
            }
            (Kind::Option { element }, Def::Option(option), _) => {
                *element = self.add(option.t(), next)?
            }
            (Kind::Tuple { elements }, _, Type::User(UserType::Struct(s))) => {
                self.fields(elements.iter_mut(), s.fields, next)?
            }
            (Kind::Struct { fields, .. }, _, Type::User(UserType::Struct(s))) => {
                self.fields(fields.iter_mut().map(|f| &mut f.schema), s.fields, next)?
            }
            (Kind::Enum { variants, .. }, _, Type::User(UserType::Enum(e))) => {
                for (variant, v) in variants.iter_mut().zip(e.variants) {
                    let fields = v.data.fields;
                    match &mut variant.payload {
                        VariantPayload::Unit => {}
                        VariantPayload::Newtype(r) => {
                            self.fields(std::iter::once(r), fields, next)?
                        }
                        VariantPayload::Tuple(rs) => self.fields(rs.iter_mut(), fields, next)?,
                        VariantPayload::Struct(fs) => {
                            self.fields(fs.iter_mut().map(|f| &mut f.schema), fields, next)?
                        }
                    }
                }
            }
            _ => bail!("unsupported payload type {}", shape.type_identifier),
        }
        let reference = SchemaRef::concrete(node.id);
        self.nodes[index] = node;
        Ok(reference)
    }

    fn fields<'a>(
        &mut self,
        refs: impl ExactSizeIterator<Item = &'a mut SchemaRef>,
        fields: &'static [Field],
        depth: usize,
    ) -> Result<()> {
        ensure!(refs.len() == fields.len(), "inconsistent Taxon field count");
        for (r, f) in refs.zip(fields) {
            ensure!(
                !f.should_skip_deserializing()
                    && !f.should_skip_serializing_unconditional()
                    && f.skip_serializing_if.is_none()
                    && !f.is_flattened(),
                "unsupported field {}",
                f.name
            );
            let source = f.shape();
            let wire = match f.proxy_shape() {
                Some(p) if source.is_type::<Duration>() && p.is_type::<DurationProxy>() => {
                    <(u64, u32)>::SHAPE
                }
                Some(p)
                    if source.is_type::<Option<Duration>>()
                        && p.is_type::<OptionalDurationProxy>() =>
                {
                    <Option<(u64, u32)>>::SHAPE
                }
                None if !f.has_any_proxy() => source,
                _ => bail!("unsupported field proxy for {}", f.name),
            };
            *r = self.add(wire, depth)?;
        }
        Ok(())
    }
}

pub(crate) fn target(r: &SchemaRef) -> SchemaId {
    let SchemaRef::Concrete { id, .. } = r else {
        unreachable!("bridge emits concrete references")
    };
    *id
}

fn describe(kind: &Kind) -> Result<Value> {
    let id = |r: &SchemaRef| target(r).to_string();
    let fields = |fs: &[taxon::Field]| {
        fs.iter()
            .map(|f| json!([f.name, f.required, id(&f.schema)]))
            .collect::<Vec<_>>()
    };
    let tuple = |rs: &[SchemaRef]| rs.iter().map(id).collect::<Vec<_>>();
    Ok(match kind {
        Kind::Primitive(p) => json!(["primitive", p.tag()]),
        Kind::List { element } => json!(["list", id(element)]),
        Kind::Option { element } => json!(["option", id(element)]),
        Kind::Array {
            element,
            dimensions,
        } => json!(["array", dimensions, id(element)]),
        Kind::Tuple { elements } => json!(["tuple", tuple(elements)]),
        Kind::Struct { name, fields: fs } => json!(["struct", name, fields(fs)]),
        Kind::Enum { name, variants } => {
            let cases: Vec<_> = variants
                .iter()
                .map(|v| {
                    let payload = match &v.payload {
                        VariantPayload::Unit => json!(["unit"]),
                        VariantPayload::Newtype(r) => json!(["newtype", id(r)]),
                        VariantPayload::Tuple(rs) => json!(["tuple", tuple(rs)]),
                        VariantPayload::Struct(fs) => json!(["struct", fields(fs)]),
                    };
                    json!([v.index, v.name, payload])
                })
                .collect();
            json!(["enum", name, cases])
        }
        _ => bail!("unsupported Taxon definition"),
    })
}
