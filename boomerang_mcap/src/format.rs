//! Shared v1 container conventions.
use anyhow::Result;
use boomerang_replay::evidence::{Channel, Representation};
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// Initial evidence attachment and digest context.
pub(crate) const MANIFEST: &str = "boomerang.manifest.v1";
/// Optional immediate source file digest.
pub(crate) const PARENT: &str = "boomerang.parent.blake3.v1";
/// Optional application-defined change to the source settings.
pub(crate) const OVERRIDE: &str = "boomerang.override.v1";
/// Profile membership and the dependency evidence for this execution.
pub(crate) const PROFILES: &str = "boomerang.profiles.v1";

/// Optional reference implementation evidence before execution completion.
pub(crate) const DEPENDENCIES: &str = "boomerang.dependencies.v1";
/// External storage stop bound to the manifest and graceful completion.
pub(crate) const STORAGE: &str = "boomerang.storage.v1";

pub(crate) fn storage(
    reason: boomerang_replay::streaming::StoragePressure,
    manifest: blake3::Hash,
    completion: &[u8],
) -> Vec<u8> {
    use boomerang_replay::streaming::StoragePressure;
    let mut bytes = vec![match reason {
        StoragePressure::FileLimit => 1,
        StoragePressure::FreeSpace => 2,
    }];
    bytes.extend_from_slice(manifest.as_bytes());
    bytes.extend_from_slice(blake3::hash(completion).as_bytes());
    bytes
}
/// Final evidence attachment and digest context.
pub(crate) const COMPLETION: &str = "boomerang.completion.v1";
/// Exclusive authored input horizon and stream summaries.
pub(crate) const SCENARIO: &str = "boomerang.scenario.v1";
/// Digest-prefixed canonical metadata.
pub(crate) const MEDIA: &str = "application/vnd.boomerang.evidence.v1";
/// Binary envelope followed by canonical Postcard bytes.
pub(crate) const MESSAGE: &str = "boomerang.logical.v1";
/// JSON description of an envelope and effective payload.
pub(crate) const SCHEMA: &str = "boomerang.logical.schema.v1";

/// Bind metadata bytes to their purpose.
pub(crate) fn digest(name: &str, bytes: &[u8]) -> [u8; 32] {
    blake3::derive_key(name, bytes)
}

/// Describe only the wire representation so identical channels share a schema.
pub(crate) fn schema(rep: &Representation) -> Result<Vec<u8>> {
    let description: Value = serde_json::from_slice(&rep.description)?;
    let mut schema = json!({
        "encoding": MESSAGE,
        "byte_order": "little",
        "header": [
            {"name":"version","type":"u8","value":1},
            {"name":"offset_ns","type":"u128"},
            {"name":"microstep","type":"u64"},
            {"name":"ordinal","type":"u64"}
        ],
        "payload": {
            "offset":33, "encoding":"postcard", "revision":rep.encoding,
            "taxon":rep.id.to_string(), "description":description
        }
    });
    // Cargo feature unification can enable serde_json's preserve_order.
    schema.sort_all_objects();
    Ok(serde_json::to_vec(&schema)?)
}

/// Keep observation identity visible to generic MCAP readers.
pub(crate) fn metadata(channel: &Channel) -> BTreeMap<String, String> {
    let (role, direction) = if channel.delivery {
        ("delivery", "input")
    } else {
        ("publication", "output")
    };
    [
        ("role".into(), role.into()),
        ("direction".into(), direction.into()),
        ("contract".into(), channel.contract.clone()),
        ("contract_version".into(), channel.version.to_string()),
        ("key".into(), channel.key.clone()),
        ("taxon".into(), channel.schema.id.to_string()),
        (
            "encoding_version".into(),
            channel.schema.encoding.to_string(),
        ),
        ("publish_time".into(), "log_time".into()),
    ]
    .into()
}
