use crate::schema::{target, Batch};
use anyhow::{bail, ensure, Context, Result};
use facet::Facet;
use taxon::{Kind, Primitive, SchemaRef, VariantPayload};

const LIMIT: usize = 64 * 1024 * 1024;

/// Encode a supported value as a single Postcard payload.
pub fn encode<T: Facet<'static>>(value: &T) -> Result<Vec<u8>> {
    let batch = Batch::of::<T>()?;
    let bytes = facet_postcard::to_vec(value)?;
    check(&batch, &bytes)?;
    Ok(bytes)
}

/// Decode one complete canonical payload after checking collection bounds.
pub fn decode<T: Facet<'static>>(bytes: &[u8]) -> Result<T> {
    check(&Batch::of::<T>()?, bytes)?;
    let value = facet_postcard::from_slice::<T>(bytes)?;
    ensure!(
        facet_postcard::to_vec(&value)? == bytes,
        "noncanonical Postcard payload"
    );
    Ok(value)
}

/// Return the original boundary bytes after successful typed validation.
pub fn validate<T: Facet<'static>>(bytes: &[u8]) -> Result<&[u8]> {
    decode::<T>(bytes)?;
    Ok(bytes)
}

/// Check the 64 MiB limit without interpreting the payload.
pub fn check_payload_size(bytes: &[u8]) -> Result<()> {
    ensure!(bytes.len() <= LIMIT, "payload exceeds 64 MiB");
    Ok(())
}

fn check(batch: &Batch, bytes: &[u8]) -> Result<()> {
    check_payload_size(bytes)?;
    let mut scan = Scan {
        bytes,
        budget: LIMIT,
    };
    scan.node(batch, 0)?;
    ensure!(scan.bytes.is_empty(), "trailing Postcard data");
    Ok(())
}

// Read length prefixes without letting Facet allocate from unchecked counts.
// Charge at least one byte per element even for zero-sized types.
struct Scan<'a> {
    bytes: &'a [u8],
    budget: usize,
}
impl Scan<'_> {
    fn skip(&mut self, n: usize) -> Result<()> {
        self.bytes = self.bytes.get(n..).context("truncated Postcard payload")?;
        Ok(())
    }
    fn byte(&mut self) -> Result<u8> {
        let (&b, tail) = self.bytes.split_first().context("missing Postcard byte")?;
        self.bytes = tail;
        Ok(b)
    }
    fn varint(&mut self, bits: u32) -> Result<u128> {
        let mut result = 0;
        for shift in (0..bits).step_by(7) {
            let byte = self.byte()?;
            let payload = u128::from(byte & 127);
            ensure!(
                payload <= u128::MAX >> (128 - bits + shift),
                "Postcard integer overflow"
            );
            result |= payload << shift;
            if byte < 128 {
                ensure!(shift == 0 || byte != 0, "non-minimal Postcard integer");
                return Ok(result);
            }
        }
        bail!("unterminated Postcard integer")
    }
    fn index(&mut self) -> Result<usize> {
        Ok(self.varint(usize::BITS)?.try_into()?)
    }
    fn child(&mut self, batch: &Batch, r: &SchemaRef) -> Result<()> {
        self.node(batch, target(r).as_u64().try_into()?)
    }
    fn fields(&mut self, batch: &Batch, fields: &[taxon::Field]) -> Result<()> {
        for field in fields {
            self.child(batch, &field.schema)?;
        }
        Ok(())
    }
    fn tuple(&mut self, batch: &Batch, rs: &[SchemaRef]) -> Result<()> {
        for r in rs {
            self.child(batch, r)?;
        }
        Ok(())
    }
    fn sequence(&mut self, batch: &Batch, r: &SchemaRef, n: usize) -> Result<()> {
        let index = usize::try_from(target(r).as_u64())?;
        let layout = &batch.layouts[index];
        let size = layout.size.max(1);
        ensure!(n <= self.budget / size, "collection exceeds payload budget");
        self.budget -= n * size;
        if layout.byte {
            return self.skip(n);
        }
        ensure!(n <= 1_000_000, "too many collection elements");
        for _ in 0..n {
            self.node(batch, index)?;
        }
        Ok(())
    }
    fn node(&mut self, batch: &Batch, index: usize) -> Result<()> {
        use Primitive::*;
        match &batch.nodes[index].kind {
            Kind::Primitive(p) => match p {
                Unit => {}
                Bool => ensure!(self.byte()? <= 1, "invalid boolean"),
                U8 | I8 => self.skip(1)?,
                F32 => self.skip(4)?,
                F64 => self.skip(8)?,
                U16 | I16 => {
                    self.varint(16)?;
                }
                U32 | I32 => {
                    self.varint(32)?;
                }
                U64 | I64 => {
                    self.varint(64)?;
                }
                U128 | I128 => {
                    self.varint(128)?;
                }
                String | Char => {
                    let n = self.index()?;
                    self.skip(n)?;
                }
                _ => bail!("unsupported Postcard scalar"),
            },
            Kind::List { element } => {
                let n = self.index()?;
                self.sequence(batch, element, n)?;
            }
            Kind::Array {
                element,
                dimensions,
            } => self.sequence(batch, element, dimensions[0].try_into()?)?,
            Kind::Option { element } => match self.byte()? {
                0 => {}
                1 => self.child(batch, element)?,
                _ => bail!("invalid option tag"),
            },
            Kind::Tuple { elements } => self.tuple(batch, elements)?,
            Kind::Struct { fields, .. } => self.fields(batch, fields)?,
            Kind::Enum { variants, .. } => {
                let variant = variants.get(self.index()?).context("invalid enum tag")?;
                match &variant.payload {
                    VariantPayload::Unit => {}
                    VariantPayload::Newtype(r) => self.child(batch, r)?,
                    VariantPayload::Tuple(rs) => self.tuple(batch, rs)?,
                    VariantPayload::Struct(fs) => self.fields(batch, fs)?,
                }
            }
            _ => bail!("unsupported Postcard shape"),
        }
        Ok(())
    }
}
