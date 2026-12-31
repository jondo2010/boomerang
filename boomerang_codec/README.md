# Hosted Postcard payloads

Use `encode` and `decode` for individual owned Facet values.
Use `validate::<T>` to forward the original bytes after typed validation.
No application Serde implementation is necessary.

Facet 0.50.0-rc.7 emits display text for an unadapted duration.
Apply these field proxies to each persisted duration.

```rust
#[derive(facet::Facet)]
struct Timing {
    #[facet(proxy = boomerang_codec::DurationProxy)]
    elapsed: std::time::Duration,
    #[facet(proxy = boomerang_codec::OptionalDurationProxy)]
    delay: Option<std::time::Duration>,
}
```

The wire pair contains seconds as u64 and nanoseconds below one billion as u32.
The optional form adds a Postcard option tag.

Compare both fields of `schema::<T>()?` before decoding.
Version 1 uses a JSON array with the format name, version, root ID and definitions in ascending ID order.
Each definition pairs a hexadecimal Taxon ID with a tagged array.
Fields retain their name, required flag and target ID.
Variants retain their ordinal, name and payload form.
Only resolved references appear in the description.

Use owned scalars, structs, tuples, ordinary tagged enums, arrays, lists and options.
Transparent pointers such as Arc retain the target schema.
The codec excludes maps, sets, recursive types and arbitrary proxies.
The schema traversal allows 48 levels and 4096 nodes.
The decoder checks the 64 MiB input limit before it reads collection counts.
Arrays and lists share a 64 MiB element budget based on element layout, with a minimum charge of one byte.
Non-byte sequences also have a limit of one million elements each.
These limits do not bound total process memory.
The encoder assumes a trusted local value and checks the resulting buffer.
