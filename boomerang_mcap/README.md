# Boomerang MCAP storage

Use `Mcap::write(path, &bundle)` after a persistent recording seals.
Export validates persistent bindings before it creates or truncates the destination.
An I/O failure can leave a partial file. Discard the file if export fails.

The first attachment contains the manifest. Exactly one completion attachment ends the data section.

- `boomerang.completion.v1` records execution termination, its boundary and accepted shutdown requests.
- `boomerang.scenario.v1` records the exclusive horizon for authored input deliveries. A scenario cannot include publications or a parent digest.

Both attachments include counts, horizons and digests for all selected streams, including silent streams.
The final attachment name selects the evidence format, even when both files contain only input deliveries.
Earlier readers reject scenarios.

All evidence attachments start with a 32-byte BLAKE3 digest of the canonical bytes that follow.
The attachment name supplies the BLAKE3 derivation context. These checks provide integrity without authentication.

`Reader::load_with_digest` returns the bundle and the BLAKE3 digest of the entire validated file.
The digest includes both magic sequences and the summary. Repacking that changes any byte changes file identity.
Use `RecordingBundle::with_parent` to identify the immediate source of a derived run.
The optional `boomerang.parent.blake3.v1` attachment follows the manifest and contains exactly 32 bytes after its integrity prefix.
`RecordingBundle::parent_digest` returns this digest. Replay requires no parent file.
Existing v1 files remain readable. Older M2 readers reject files with the additional attachment.

An execution can include one `boomerang.override.v1` attachment after the optional parent and before channels.
It stores the override schema and canonical Postcard value. Older readers reject this attachment.
Use `with_override` to supply the change. Use `recorded_override::<T>()` to check the schema and decode it.
Strict comparison still requires identical effective configurations. It ignores differences in provenance.

Each channel describes one observation, including silent observations.
The JSON schema describes the 33-byte logical header and the canonical Postcard payload.
Use the header for replay order. MCAP times and sequence numbers support navigation.
Export normalizes the epoch to zero, including after import from a nonzero epoch.
This preserves logical offsets and changes absolute index times.
M1 supplies no physical publication time. Each channel marks the fallback to log time.

Enable the facade feature `mcap` to use `boomerang::replay::Mcap`.
Call `Mcap::open(path)?.load::<Config>(&app)?` after declaration and before deployment compilation.
Validate the restored configuration against application rules before reactor initialization.

The reader accepts the uncompressed v1 writer profile with an empty MCAP profile string.
It limits each record to 128 MiB and checks CRCs, attachment placement and summary declaration copies.
It reads messages in file order. It ignores navigation index contents.
Replay validates each declared stream against the manifest and completion evidence.

Use `Mcap::compare(reference, candidate)` to compare complete recordings without application declarations.
It returns `ComparisonOutcome::Equivalent` or `ComparisonOutcome::Diverged` for compatible evidence.
Invalid evidence or incompatible configurations and stream declarations return errors.
Compare two executions or two scenarios. A mixed pair returns an incompatibility error.
Scenarios must match through the same exclusive horizon. A horizon difference counts at the earlier horizon.
Comparison ignores parent identity and treats encoded payloads as opaque bytes.
The first pass retains stream summaries. If streams differ, a second pass retains their histories from both files.
Both second-pass file digests must match their first-pass values.
