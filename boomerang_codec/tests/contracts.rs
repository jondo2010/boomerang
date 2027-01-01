use boomerang_codec::{decode, encode, encode_bounded, schema, Result};
use facet::Facet;
use std::time::Duration;

#[derive(Debug, PartialEq, Facet)]
struct Times {
    #[facet(proxy = boomerang_codec::DurationProxy)]
    captured: Duration,
    #[facet(proxy = boomerang_codec::OptionalDurationProxy)]
    delay: Option<Duration>,
}

#[test]
fn durations() -> Result<()> {
    let d = Duration::from_nanos(766666682);
    let pair = (0u64, 766666682u32);
    for delay in [None, Some(d)] {
        let value = Times { captured: d, delay };
        let bytes = encode(&(pair, delay.map(|_| pair)))?;
        assert_eq!(encode(&value)?, bytes);
        assert_eq!(decode::<Times>(&bytes)?, value);
    }
    assert!(decode::<Times>(&encode(&(0u64, 1_000_000_000u32, 0u8))?).is_err());
    assert!(schema::<Duration>().is_err());
    mod wire {
        #[derive(facet::Facet)]
        pub struct Times {
            captured: (u64, u32),
            delay: Option<(u64, u32)>,
        }
    }
    assert_eq!(schema::<Times>()?, schema::<wire::Times>()?);
    Ok(())
}

#[test]
fn strict_decode() {
    for bytes in [&[0, 0][..], &[128, 0], &[128]] {
        assert!(decode::<u32>(bytes).is_err());
    }
    assert!(decode::<bool>(&[2]).is_err());
    assert!(decode::<Vec<()>>(&[0xff, 0xff, 0xff, 0x7f]).is_err());
}

#[test]
fn nested_schema_change() -> Result<()> {
    macro_rules! version {
        ($module:ident,$width:ty) => {
            mod $module {
                use facet::Facet;
                #[derive(Facet)]
                struct Image {
                    width: $width,
                }
                #[derive(Facet)]
                pub struct Frame {
                    image: std::sync::Arc<Image>,
                }
            }
        };
    }
    version!(old, u32);
    version!(new, u64);
    let before = schema::<old::Frame>()?;
    let after = schema::<new::Frame>()?;
    assert_ne!(before.id, after.id);
    assert_ne!(before.description, after.description);
    Ok(())
}

#[test]
fn cross_codec_vectors() -> Result<()> {
    use boomerang_federated::wire::{PayloadCodec, PostcardCodec};
    macro_rules! shared {
        ($ty:ty,$val:expr) => {{
            let v: $ty = $val;
            type C = PostcardCodec<$ty, 128>;
            let mut buf = [0; 128];
            let n = C::encode(&v, &mut buf).unwrap();
            let b = encode(&v)?;
            assert_eq!(b, &buf[..n]);
            assert_eq!(v, decode::<$ty>(&buf[..n])?);
            assert_eq!(v, C::decode(&b, &mut buf).unwrap());
        }};
    }
    assert_eq!(encode(&300u32)?, [0xac, 2]);
    shared!(u32, 300);
    shared!(i64, i64::MIN);
    shared!(i64, i64::MAX);
    shared!([u16; 3], [0, 129, 65535]);
    shared!((u32, [i16; 3]), (300, [-5, 1, 99]));
    Ok(())
}

#[test]
fn forward_nested_bytes() -> Result<()> {
    #[derive(Facet, Debug, PartialEq)]
    #[repr(u8)]
    enum Record {
        Empty,
        Image(std::sync::Arc<Vec<u8>>),
    }
    let record = Record::Image(std::sync::Arc::new(vec![0; 65536]));
    let bytes = encode(&record)?;
    let bounded = encode_bounded(&record, bytes.len())?;
    assert_eq!(bounded, bytes);
    assert!(bounded.capacity() <= bytes.len());
    assert!(encode_bounded(&record, bytes.len() - 1).is_err());
    assert_eq!(decode::<Record>(&bytes)?, record);
    let accepted = boomerang_codec::validate::<Record>(&bytes)?;
    assert!(std::ptr::eq(accepted, bytes.as_slice()));
    assert!(schema::<std::collections::HashSet<u32>>().is_err());
    Ok(())
}

#[test]
fn pointer_collections_obey_element_limit() -> Result<()> {
    use std::sync::Arc;
    #[derive(facet::Facet)]
    #[repr(align(64))]
    struct Aligned(u32);
    let value = Arc::new(Aligned(7));
    assert_eq!(
        boomerang_codec::decoded_bytes::<Arc<Aligned>>(&encode(&value)?)?,
        size_of::<Arc<Aligned>>() + 128
    );
    let bytes = encode(&vec![0u8; 1_000_001])?;
    assert_eq!(schema::<Vec<u8>>()?, schema::<Vec<Arc<u8>>>()?);
    assert!(decode::<Vec<Arc<u8>>>(&bytes).is_err());
    Ok(())
}
